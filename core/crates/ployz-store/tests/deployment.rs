#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Admission, runner ownership, replay and partial Node Outcomes, through the Store's
//! interface only, on SQLite and on Postgres (see `backend`).

use ployz_core::config::ReviewLifecycleKind;
use ployz_core::scrub::SealedValues;
use ployz_core::scrub::excerpt::{LineCap, LogExcerpt, LogText, Withheld};
use ployz_core::{
    ConfigFileName, ConfigName, DeployOutcome, DeployPreview, ExecutionError, MachineId,
    MachineName, OperationRow, QualifiedService, RpcError, RpcErrorCode, ServiceName,
};
use ployz_store::{
    Actor, Admit, Approval, ApprovalDigest, Asks, AttachConfig, Cancel, Change, Claimed, Command,
    ConfigId, ConfigMountAt, ConfigStore, ConfigsQuery, CreateConfig, CreateProject, CreateService,
    DeleteConfig, Deploy, DeploymentId, DeploymentStatus, DeploymentStep, DeploymentSummary,
    DeploymentWarning, DeploymentsQuery, DetachConfig, DiffQuery, DiffView, Discard, Edit,
    EnvironmentId, EnvironmentRef, FailedAt, IngressAction, IngressFailure, IngressRepair,
    NamespaceQuery, NodeStatus, OrganizationId, Permission, PlanQuery, Principal, ProjectId,
    ProjectName, Publish, PutConfigFile, Query, RemoveService, RenameConfig, RenameService, Retry,
    Revision, RolloutEffect, RolloutStage, RowPhase, RowState, RowTracker, RunEvidence, RunnerId,
    RunningObservation, ServerProgress, ServerRow, ServiceLineageId, ServiceQuery, ServicesQuery,
    SettingPath, Start, StepName, StoppedBy, Trusted, UploadBase, UploadedSource, View, Written,
};
use serde_json::{Value, json};

use ployz_store::testing::backend;

const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const ENVIRONMENT: &str = "00000000-0000-4000-8000-000000000002";

/// A store with Project `shop` and new Services `web` and `api`.
fn shop() -> (ConfigStore, Actor) {
    shop_in(backend::open())
}

fn shop_in(store: ConfigStore) -> (ConfigStore, Actor) {
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse(PROJECT).unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse(ENVIRONMENT).unwrap(),
                region: None,
            },
        )
        .unwrap();
    for (n, name) in [(3, "web"), (4, "api")] {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(format!("00000000-0000-4000-8000-00000000000{n}"))
                        .unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    image: Some("nginx:1".into()),
                    template: None,
                },
            )
            .unwrap();
    }
    (store, who)
}

fn id(n: u8) -> DeploymentId {
    DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap()
}

fn runner(name: &str) -> RunnerId {
    RunnerId::parse(name).unwrap()
}

fn admit(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    services: &[&str],
    version: Option<String>,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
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
}

fn diff(store: &ConfigStore, who: &Actor) -> DiffView {
    store.read(who, &DiffQuery::default()).unwrap()
}

fn changed(store: &ConfigStore, who: &Actor) -> Vec<String> {
    diff(store, who)
        .changes
        .into_iter()
        .map(|change| change.name)
        .collect()
}

fn configs(store: &ConfigStore, who: &Actor) -> Vec<(String, bool, Option<ReviewLifecycleKind>)> {
    store
        .read(who, &ConfigsQuery::default())
        .unwrap()
        .configs
        .into_iter()
        .map(|listing| {
            (
                listing.config.name.to_string(),
                listing.deployed,
                listing.change,
            )
        })
        .collect()
}

fn set_replicas(store: &ConfigStore, who: &Actor, service: &str, replicas: u8) {
    store
        .write(
            who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse(&format!("{service}.replicas")).unwrap(),
                    value: json!(replicas),
                }],
            },
        )
        .unwrap();
}

/// A distinct operation per Service, attributed to it.
fn operation(service: &str) -> Value {
    let container = match service {
        "web" => "a",
        "worker" => "c",
        _ => "b",
    };
    json!({"type": "remove_container", "machine_id": "a".repeat(32), "container_id": container.repeat(64)})
}

fn preview(services: &[&str]) -> DeployPreview {
    serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": services.iter().enumerate().map(|(index, service)| json!({
            "index": index, "machine_id": "a".repeat(32), "service_name": service,
            "operation": operation(service), "status": {"type": "pending"}
        })).collect::<Vec<_>>(),
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap()
}

fn succeeded(services: &[&str]) -> RunEvidence {
    RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "success",
            "completed": services.iter().map(|service| operation(service)).collect::<Vec<_>>()
        }))),
        removed: Vec::new(),
    }
}

fn outcome(value: Value) -> DeployOutcome<ExecutionError> {
    serde_json::from_value(value).unwrap()
}

fn code(result: Result<impl std::fmt::Debug, RpcError>) -> RpcErrorCode {
    result.unwrap_err().code
}

/// The nodes Deployment `n` marks cancelled: Failed, read Cancelled.
fn cancelled_nodes(store: &ConfigStore, who: &Actor, n: u8) -> Vec<String> {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .nodes
        .into_iter()
        .filter(|node| node.cancelled)
        .map(|node| node.node.name().to_owned())
        .collect()
}

/// Whether Deployment `n`'s outcome says its cancel stopped the operation it names.
fn outcome_cancelled(store: &ConfigStore, who: &Actor, n: u8) -> bool {
    let outcome = store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .deployment
        .outcome;
    let Some(ployz_store::Outcome::Executed { cancelled, .. }) = outcome else {
        panic!("expected an executed outcome, got {outcome:?}");
    };
    cancelled
}

fn nodes(store: &ConfigStore, who: &Actor, n: u8) -> Vec<(String, NodeStatus)> {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| (node.node.name().to_owned(), node.outcome))
        .collect()
}

#[test]
fn diff_and_a_deployment_list_each_kind_of_node_by_name_not_by_id() {
    let (store, who) = shop();
    sentry(&store, &who);
    // web's id sorts before api's.
    assert_eq!(changed(&store, &who), ["api", "web", "sentry"]);
    admit(&store, &who, 1, &[], None).unwrap();
    assert_eq!(
        nodes(&store, &who, 1)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        ["api", "web", "sentry"]
    );
}

#[test]
fn a_recreated_service_lists_after_the_one_it_replaces_whichever_id_sorts_first() {
    // The replacement's id sorts below the original's (…03) in one run, above it in the other.
    for replacement in [
        "00000000-0000-4000-8000-000000000000",
        "00000000-0000-4000-8000-0000000000ff",
    ] {
        let (store, who) = shop();
        backend::deploy(&store, &who, "production", 1);
        store
            .write(
                &who,
                &RemoveService {
                    environment: EnvironmentRef::default(),
                    service: ServiceName::parse("web").unwrap(),
                },
            )
            .unwrap();
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(replacement).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("web").unwrap(),
                    image: Some("nginx:2".into()),
                    template: None,
                },
            )
            .unwrap();
        let view = diff(&store, &who);
        for changes in [view.changes.clone(), view.review_changes()] {
            let listed: Vec<_> = changes
                .iter()
                .map(|change| (change.name.as_str(), change.lifecycle))
                .collect();
            assert_eq!(
                listed,
                [
                    ("web", ReviewLifecycleKind::Delete),
                    ("web", ReviewLifecycleKind::Create)
                ],
                "replacement {replacement}"
            );
        }
        admit(&store, &who, 2, &[], None).unwrap();
        let ids: Vec<_> = store
            .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
            .unwrap()
            .nodes
            .into_iter()
            .map(|node| node.node.id().to_owned())
            .collect();
        assert_eq!(
            ids,
            [
                "00000000-0000-4000-8000-000000000004",
                "00000000-0000-4000-8000-000000000003",
                replacement
            ],
            "replacement {replacement}"
        );
    }
}

#[test]
fn a_deploy_publishes_then_its_runner_records_it_into_applied_state() {
    let (store, who) = shop();
    let admitted = admit(&store, &who, 1, &[], None).unwrap();
    assert_eq!(
        (admitted.status, admitted.saved, admitted.number),
        (DeploymentStatus::Queued, Revision(1), Some(1))
    );
    // The submitted Deployment is Head now, so nothing is staged.
    assert!(changed(&store, &who).is_empty());

    let a = runner("runner-a");
    let claimed = store.claim(&id(1), &a).unwrap();
    assert_eq!(claimed.deployment.status, DeploymentStatus::Running);
    assert_eq!(claimed.intent.namespace.as_str(), "shop-production");
    assert_eq!(claimed.intent.target.len(), 2);
    assert!(claimed.intent.options.selected.is_empty());
    // Claiming again renews the lease from the clock, so only the lease may move.
    let again = store.claim(&id(1), &a).unwrap();
    assert!(again.lease_until >= claimed.lease_until);
    assert_eq!(
        Claimed {
            lease_until: claimed.lease_until,
            ..again
        },
        claimed
    );
    assert_eq!(
        code(store.claim(&id(1), &runner("runner-b"))),
        RpcErrorCode::Conflict
    );

    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    // Recording the same evidence twice changes nothing; another runner never may.
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    assert_eq!(
        code(store.record(&id(1), &runner("runner-b"), succeeded(&["web", "api"]))),
        RpcErrorCode::Conflict
    );
    let recorded = store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(
        recorded,
        store
            .record(&id(1), &a, succeeded(&["web", "api"]))
            .unwrap()
    );
    assert_eq!(recorded.status, DeploymentStatus::Applied);
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Deployed),
            ("web".to_owned(), NodeStatus::Deployed)
        ]
    );
    assert!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
            .unwrap()
            .preview
            .is_some()
    );
    assert!(changed(&store, &who).is_empty());
    assert_eq!(code(store.claim(&id(1), &a)), RpcErrorCode::Conflict);

    // Applied State is the new Head: a later edit shows against it.
    set_replicas(&store, &who, "web", 3);
    assert_eq!(changed(&store, &who), ["web"]);

    // A Deploy of every Service settles the ones its preview plans nothing for
    // as soon as it records that preview, not once it ends.
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    assert_eq!(
        nodes(&store, &who, 2),
        [
            ("api".to_owned(), NodeStatus::Unchanged),
            ("web".to_owned(), NodeStatus::Pending)
        ]
    );
    // Ending without executing leaves what the preview settled: nothing ran on api either way.
    store
        .record(&id(2), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    assert_eq!(
        nodes(&store, &who, 2),
        [
            ("api".to_owned(), NodeStatus::Unchanged),
            ("web".to_owned(), NodeStatus::NotAttempted)
        ]
    );
}

fn step(
    name: StepName,
    service: Option<&str>,
    started_at: i64,
    ended_at: Option<i64>,
) -> DeploymentStep {
    DeploymentStep {
        name,
        service: service.map(|service| ServiceName::parse(service).unwrap()),
        started_at,
        ended_at,
    }
}

#[test]
fn a_deployment_keeps_live_at_after_the_store_records_its_end_and_cleanup() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    let claimed = store.claim(&id(1), &a).unwrap();
    let at = claimed.deployment.started_at.unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: Some(at) })
        .unwrap();
    let switching = summary(&store, &who, 1);
    assert_eq!(switching.live_at, Some(at));
    assert_eq!(switching.ended_at, None);

    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Finished {
                warnings: Vec::new(),
            },
        )
        .unwrap();

    let deployment = summary(&store, &who, 1);
    assert_eq!(deployment.live_at, Some(at));
    assert!(at <= deployment.ended_at.unwrap());
    assert_eq!(deployment.cleanup, None);
    assert_eq!(serde_json::to_value(deployment).unwrap()["live_at"], at);
}

#[test]
fn a_late_finishing_write_cannot_reopen_expired_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    let at = store.claim(&id(1), &a).unwrap().deployment.started_at;
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: at })
        .unwrap();
    assert_eq!(
        summary(&store, &who, 1).cleanup,
        Some(ployz_store::CleanupStatus::Pending)
    );
    backend::execute(&url, "UPDATE config_deployment SET cleanup_deadline = 1");
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    let expired = summary(&store, &who, 1);
    assert_eq!(
        expired.cleanup,
        Some(ployz_store::CleanupStatus::Unconfirmed)
    );

    for live_at in [None, at] {
        assert_eq!(
            code(store.record(&id(1), &a, RunEvidence::Finishing { live_at })),
            RpcErrorCode::Conflict
        );
        assert_eq!(summary(&store, &who, 1), expired);
    }
}

#[test]
fn history_keeps_the_newest_switch_after_its_cleanup_task_fails() {
    let (store, who) = shop();
    deployment_with_pending_cleanup(&store, &who);
    set_replicas(&store, &who, "web", 3);
    let second = admit(&store, &who, 2, &[], None).unwrap().saved;
    let runner = runner("runner-a");
    store.claim(&id(2), &runner).unwrap();
    store
        .record(
            &id(2),
            &runner,
            RunEvidence::Prepared(preview(&["web", "api"])),
        )
        .unwrap();
    let at = summary(&store, &who, 1).live_at.unwrap() + 1;
    store
        .record(
            &id(2),
            &runner,
            RunEvidence::Finishing { live_at: Some(at) },
        )
        .unwrap();
    assert_eq!(
        marks(&store, &who).0,
        Some(second),
        "the switch is live before Apply"
    );
    store
        .record(&id(2), &runner, succeeded(&["web", "api"]))
        .unwrap();
    let failed = store
        .record(&id(2), &runner, RunEvidence::RuntimeFailed)
        .unwrap();
    assert_eq!(failed.status, DeploymentStatus::Applied);
    assert_eq!(
        failed.cleanup,
        Some(ployz_store::CleanupStatus::Unconfirmed)
    );
    assert_eq!(failed.live_at, Some(at));
    assert_eq!(marks(&store, &who).0, Some(second));
}

fn deployment_with_pending_cleanup(store: &ConfigStore, who: &Actor) -> RunnerId {
    admit(store, who, 1, &[], None).unwrap();
    let runner = runner("runner-a");
    let at = store.claim(&id(1), &runner).unwrap().deployment.started_at;
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::Prepared(preview(&["web", "api"])),
        )
        .unwrap();
    store
        .record(&id(1), &runner, RunEvidence::Finishing { live_at: at })
        .unwrap();
    store
        .record(&id(1), &runner, succeeded(&["web", "api"]))
        .unwrap();
    let deployment = summary(store, who, 1);
    assert_eq!(deployment.status, DeploymentStatus::Applied);
    assert_eq!(
        deployment.cleanup,
        Some(ployz_store::CleanupStatus::Pending)
    );
    runner
}

#[test]
fn a_held_postgres_renewal_cannot_overwrite_unconfirmed_cleanup() {
    if let Some(result) = expire_cleanup_while_postgres_write_is_held(HeldCleanupWrite::Renewal) {
        assert_eq!(code(result), RpcErrorCode::Conflict);
    }
}

#[test]
fn a_held_postgres_runtime_failure_keeps_the_applied_status_after_cleanup_expires() {
    if let Some(result) =
        expire_cleanup_while_postgres_write_is_held(HeldCleanupWrite::RuntimeFailure)
    {
        result.unwrap();
    }
}

enum HeldCleanupWrite {
    Renewal,
    RuntimeFailure,
}

fn expire_cleanup_while_postgres_write_is_held(
    write: HeldCleanupWrite,
) -> Option<Result<DeploymentSummary, RpcError>> {
    use ployz_store::CleanupStatus;
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    if url.starts_with("sqlite:") {
        return None;
    }
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    let runner = deployment_with_pending_cleanup(&store, &who);
    let writer = ConfigStore::open(
        &format!("{url}?application_name=held_cleanup_write"),
        backend::key(),
    )
    .unwrap();
    let mut database = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let (column, evidence) = match write {
        HeldCleanupWrite::Renewal => ("cleanup_deadline", RunEvidence::Finishing { live_at: None }),
        HeldCleanupWrite::RuntimeFailure => ("cleanup_status", RunEvidence::RuntimeFailed),
    };
    database
        .batch_execute(&format!(
            "CREATE FUNCTION hold_cleanup_write() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF current_setting('application_name') = 'held_cleanup_write' THEN
             PERFORM pg_advisory_xact_lock(8111);
           END IF;
           RETURN NULL;
         END $$;
         CREATE TRIGGER hold_cleanup_write
           BEFORE UPDATE OF {column} ON config_deployment
           FOR EACH STATEMENT EXECUTE FUNCTION hold_cleanup_write();
         SELECT pg_advisory_lock(8111);",
        ))
        .unwrap();
    let write = std::thread::spawn(move || writer.record(&id(1), &runner, evidence));
    let through = Instant::now() + Duration::from_secs(5);
    loop {
        let waiting: bool = database
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
              WHERE application_name = 'held_cleanup_write' AND datname = current_database()
                AND wait_event_type = 'Lock' AND wait_event = 'advisory')",
                &[],
            )
            .unwrap()
            .get(0);
        if waiting {
            break;
        }
        assert!(
            Instant::now() < through,
            "the runner did not reach its held write"
        );
        // real-wait: Postgres exposes the gate only once the independent writer is waiting.
        std::thread::sleep(Duration::from_millis(10));
    }
    database
        .execute("UPDATE config_deployment SET cleanup_deadline = 1", &[])
        .unwrap();
    assert_eq!(
        summary(&store, &who, 1).cleanup,
        Some(CleanupStatus::Unconfirmed)
    );
    let stored: String = database
        .query_one("SELECT cleanup_status FROM config_deployment", &[])
        .unwrap()
        .get(0);
    assert_eq!(stored, "unconfirmed");
    database
        .execute(
            "UPDATE config_deployment SET cleanup_deadline = 9223372036854775807",
            &[],
        )
        .unwrap();
    database
        .batch_execute("SELECT pg_advisory_unlock(8111)")
        .unwrap();
    let result = write.join().unwrap();
    let view = summary(&store, &who, 1);
    assert_eq!(view.cleanup, Some(CleanupStatus::Unconfirmed));
    assert_eq!(view.status, DeploymentStatus::Applied);
    if let Ok(receipt) = &result {
        assert_eq!(receipt, &view);
    }
    Some(result)
}

#[test]
fn finished_saves_warnings_without_clearing_unconfirmed_cleanup() {
    use ployz_core::{ContainerId, DeployWarning};
    use ployz_store::CleanupStatus;

    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    let runner = deployment_with_pending_cleanup(&store, &who);
    backend::execute(&url, "UPDATE config_deployment SET cleanup_deadline = 1");
    assert_eq!(
        summary(&store, &who, 1).cleanup,
        Some(CleanupStatus::Unconfirmed)
    );

    // Even a deadline that would now be in the future cannot undo the observed state.
    backend::execute(
        &url,
        "UPDATE config_deployment SET cleanup_deadline = 9223372036854775807",
    );
    let warning = DeployWarning::LeftRunning {
        service: "shop-production/web".parse().unwrap(),
        machine: "edge".into(),
        container_id: ContainerId::parse("a".repeat(64)).unwrap(),
        reason: "docker is busy".into(),
        unrouted: false,
        unanswered: false,
    };
    let finished = store
        .record(
            &id(1),
            &runner,
            RunEvidence::Finished {
                warnings: vec![warning.clone()],
            },
        )
        .unwrap();
    assert_eq!(finished.status, DeploymentStatus::Applied);
    assert_eq!(finished.cleanup, Some(CleanupStatus::Unconfirmed));
    assert!(
        finished
            .warnings
            .contains(&DeploymentWarning::Deploy { warning })
    );
    drop(store);
    let reopened = ConfigStore::open(&url, backend::key()).unwrap();
    assert_eq!(summary(&reopened, &who, 1), finished);
}

#[test]
fn cleanup_migration_keeps_a_runner_deadline_from_the_legacy_document() {
    use ployz_core::{ContainerId, DeployWarning};
    use ployz_store::CleanupStatus;

    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    let runner = deployment_with_pending_cleanup(&store, &who);
    let warning = DeployWarning::LeftRunning {
        service: "shop-production/web".parse().unwrap(),
        machine: "edge".into(),
        container_id: ContainerId::parse("a".repeat(64)).unwrap(),
        reason: "docker is busy\0still running".into(),
        unrouted: false,
        unanswered: false,
    };
    store
        .record(&id(1), &runner, RunEvidence::Warned(warning.clone()))
        .unwrap();
    rewrite_run(&url, 1, |run| run["cleanup_until"] = json!(1));
    drop(store);
    for sql in [
        "ALTER TABLE config_deployment DROP COLUMN cleanup_status",
        "ALTER TABLE config_deployment DROP COLUMN cleanup_deadline",
        "DELETE FROM config_migration WHERE name = '0059_deployment_cleanup'",
    ] {
        backend::execute(&url, sql);
    }
    let reopened = ConfigStore::open(&url, backend::key()).unwrap();
    let migrated = summary(&reopened, &who, 1);
    assert_eq!(migrated.cleanup, Some(CleanupStatus::Unconfirmed));
    assert!(
        migrated
            .warnings
            .contains(&DeploymentWarning::Deploy { warning })
    );
}

#[test]
fn a_waiting_service_keeps_a_partial_switch_from_being_live() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    let at = store
        .claim(&id(1), &a)
        .unwrap()
        .deployment
        .started_at
        .unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Prepared(preview_with_waiting(&["web"], "api")),
        )
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: Some(at) })
        .unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(
        view.deployment.live_at, None,
        "api had no Volume writer and was never executed"
    );
}

#[test]
fn an_applied_deploy_without_a_switch_has_no_live_at() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    let mut plan = preview_with_waiting(&[], "api");
    plan.blocked
        .extend(preview_with_waiting(&[], "web").blocked);
    store
        .record(&id(1), &a, RunEvidence::Prepared(plan))
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: None })
        .unwrap();
    assert_eq!(summary(&store, &who, 1).live_at, None);
    store.record(&id(1), &a, succeeded(&[])).unwrap();
    let applied = summary(&store, &who, 1);
    assert_eq!(applied.status, DeploymentStatus::Applied);
    assert_eq!(
        applied.live_at, None,
        "zero operations ran and no Service switched"
    );
}

#[test]
fn a_live_switch_does_not_complete_a_siblings_in_place_update() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let runner = runner("runner-a");
    let at = store
        .claim(&id(1), &runner)
        .unwrap()
        .deployment
        .started_at
        .unwrap();
    let mut plan = preview(&["web", "api"]);
    let spec = |name, service_id: &str| {
        json!({
            "service_id": service_id.repeat(32), "name": name,
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx:1", "pull_policy": "missing"},
        })
    };
    plan.operations[0].operation = serde_json::from_value(json!({
        "type": "run_container", "machine_id": "a".repeat(32),
        "skip_health_monitor": false, "spec": spec("web", "c"),
    }))
    .unwrap();
    plan.operations[1].operation = serde_json::from_value(json!({
        "type": "update_container", "machine_id": "a".repeat(32),
        "container_id": "b".repeat(64), "spec": spec("api", "d"),
    }))
    .unwrap();
    let rows_at_switch = [
        ("web", RowPhase::WaitingForSwitch),
        ("api", RowPhase::UpdatingContainer),
    ]
    .into_iter()
    .map(
        |(service, phase)| ployz_core::deploy_progress::ServerProgress {
            service: ServiceName::parse(service).unwrap(),
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            server: "a".into(),
            state: RowState::Running {
                phase,
                serving: service == "api",
                wait: None,
            },
            stopped: false,
            at: None,
            exec: None,
            seq: None,
        },
    )
    .collect();
    store
        .record(&id(1), &runner, RunEvidence::Prepared(plan))
        .unwrap();
    store
        .record(&id(1), &runner, RunEvidence::Progress(rows_at_switch))
        .unwrap();

    store
        .record(
            &id(1),
            &runner,
            RunEvidence::Finishing { live_at: Some(at) },
        )
        .unwrap();
    assert_eq!(summary(&store, &who, 1).live_at, Some(at));
    let states: std::collections::BTreeMap<_, _> = rows(&store, &who, 1)
        .into_iter()
        .map(|(name, rows)| (name, rows.into_iter().next().unwrap().state))
        .collect();
    assert_eq!(states["web"], RowState::Completed);
    assert_eq!(
        states["api"],
        RowState::Running {
            phase: RowPhase::UpdatingContainer,
            serving: true,
            wait: None,
        }
    );
}

#[test]
fn a_late_switch_changes_neither_an_applied_deployment_nor_its_cleanup() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    let at = store
        .claim(&id(1), &a)
        .unwrap()
        .deployment
        .started_at
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: None })
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    let before = summary(&store, &who, 1);
    assert_eq!(before.status, DeploymentStatus::Applied);
    assert_eq!(before.live_at, None);

    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: Some(at) })
        .unwrap();
    assert_eq!(summary(&store, &who, 1), before);

    store
        .record(
            &id(1),
            &a,
            RunEvidence::Finished {
                warnings: Vec::new(),
            },
        )
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: Some(at) })
        .unwrap();
    let after = summary(&store, &who, 1);
    assert_eq!(
        (after.status, after.live_at, after.cleanup),
        (DeploymentStatus::Applied, None, None)
    );
}

#[test]
fn live_at_stays_at_the_switch_when_the_end_clock_is_earlier() {
    let (store, who, url, _dir) = own_shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    let at = store
        .claim(&id(1), &a)
        .unwrap()
        .deployment
        .started_at
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Finishing { live_at: Some(at) })
        .unwrap();
    assert_eq!(summary(&store, &who, 1).live_at, Some(at));
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();

    // Simulate the end written after the wall clock stepped back.
    let ended = at - 120;
    backend::execute(
        &url,
        &format!("UPDATE config_deployment SET ended = {ended}"),
    );
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(view.deployment.ended_at, Some(ended));
    assert_eq!(view.deployment.live_at, Some(at));
}

#[test]
fn a_deployment_keeps_its_steps_in_order_and_the_one_it_stopped_in_open() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    store
        .record_steps(&id(1), &[step(StepName::Preparing, None, 1_000, None)])
        .unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record_steps(
            &id(1),
            &[
                step(StepName::Preparing, None, 1_000, Some(1_500)),
                step(StepName::Building, Some("web"), 1_600, Some(2_400)),
                step(StepName::Uploading, Some("web"), 1_500, Some(1_600)),
                step(StepName::HealthCheck, Some("web"), 2_900, None),
            ],
        )
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::NotExecuted("unhealthy".into()))
        .unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
    let summary = &view.deployment;
    assert!(
        view.steps.contains(&step(
            StepName::Queued,
            None,
            summary.admitted_at * 1000,
            summary.started_at.map(|claimed| claimed * 1000)
        )),
        "the claim records the wait for a runner: {:?}",
        view.steps
    );
    assert_eq!(
        view.steps
            .iter()
            .filter(|step| step.name != StepName::Queued)
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            step(StepName::Preparing, None, 1_000, Some(1_500)),
            step(StepName::Uploading, Some("web"), 1_500, Some(1_600)),
            step(StepName::Building, Some("web"), 1_600, Some(2_400)),
            step(StepName::HealthCheck, Some("web"), 2_900, None),
        ]
    );
}

#[test]
fn a_failed_ingress_repair_leaves_the_deploy_applied_with_a_warning() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let taken = IngressFailure::PortTaken {
        cause: "failed to bind host port 0.0.0.0:80/tcp: address already in use".into(),
    };
    let repairs = vec![
        IngressRepair {
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            server: "web-1".into(),
            action: IngressAction::Create,
            failure: Some(taken.clone()),
        },
        IngressRepair {
            machine: MachineId::parse("b".repeat(32)).unwrap(),
            server: "web-2".into(),
            action: IngressAction::Start,
            failure: None,
        },
    ];
    store
        .record(&id(1), &a, RunEvidence::Ingress(repairs.clone()))
        .unwrap();
    let recorded = store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();

    let warning = DeploymentWarning::IngressNotServing {
        server: "web-1".into(),
        ingress: taken,
    };
    assert_eq!(recorded.status, DeploymentStatus::Applied);
    assert_eq!(recorded.warnings, std::slice::from_ref(&warning));
    assert_eq!(recorded.ingress, repairs);
    let read = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap()
        .deployment;
    assert_eq!((read.warnings, read.ingress), (vec![warning], repairs));
}

#[test]
fn an_unchecked_ingress_leaves_the_deploy_applied_with_one_warning() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let cause = "Couldn't list the Cluster's Servers.".to_owned();
    for _ in 0..2 {
        store
            .record(&id(1), &a, RunEvidence::IngressUnchecked(cause.clone()))
            .unwrap();
    }
    let recorded = store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();

    let warning = DeploymentWarning::IngressUnchecked { cause };
    assert_eq!(recorded.status, DeploymentStatus::Applied);
    assert_eq!(recorded.warnings, std::slice::from_ref(&warning));
    let read = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap()
        .deployment;
    assert_eq!(read.warnings, [warning]);
}

#[test]
fn a_deploy_warning_shows_once_on_the_applied_deploy() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let mismatch = ployz_core::DeployWarning::ImagePortMismatch {
        service: "web".parse().unwrap(),
        service_id: ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
        image: "nginx".into(),
        machines: vec![MachineId::parse("a".repeat(32)).unwrap()],
        exposed: vec![80],
        routed: vec![8080],
    };
    for _ in 0..2 {
        store
            .record(&id(1), &a, RunEvidence::Warned(mismatch.clone()))
            .unwrap();
    }
    let recorded = store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();

    let warning = DeploymentWarning::Deploy { warning: mismatch };
    assert_eq!(recorded.status, DeploymentStatus::Applied);
    assert_eq!(recorded.warnings, std::slice::from_ref(&warning));
    assert_eq!(
        serde_json::to_value(&warning).unwrap(),
        serde_json::json!({"warning": {
            "type": "image_port_mismatch",
            "service": "web",
            "service_id": "c".repeat(32),
            "image": "nginx",
            "machines": ["a".repeat(32)],
            "exposed": [80],
            "routed": [8080],
        }})
    );
    let read = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap()
        .deployment;
    assert_eq!(read.warnings, [warning]);
}

fn sentry(store: &ConfigStore, who: &Actor) {
    store
        .write(
            who,
            &CreateConfig {
                id: ConfigId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: ConfigName::parse("sentry").unwrap(),
                mounts: vec![ConfigMountAt {
                    service: ServiceName::parse("web").unwrap(),
                    dir: "/etc/sentry".into(),
                }],
            },
        )
        .unwrap();
    put_sentry(store, who, "url: http://api:${{ api.PORT }}\n");
}

fn put_sentry(store: &ConfigStore, who: &Actor, content: &str) {
    store
        .write(
            who,
            &PutConfigFile {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("sentry").unwrap(),
                file: ConfigFileName::parse("config.yml").unwrap(),
                content: content.into(),
                mode: None,
                uid: None,
                gid: None,
            },
        )
        .unwrap();
}

/// A replayed edit must not rotate a secret that referrers and an initialized
/// database already use, and generate seals over a plain value.
#[test]
fn a_replayed_generate_keeps_its_secret_and_seals_over_plain_text() {
    let (store, who) = shop();
    let keypair = ployz_core::Keypair::generate();
    let trusted = Trusted {
        sealing: Some(ployz_store::SealingRecipient {
            public_key: keypair.public(),
        }),
        ..Trusted::default()
    };
    let edit = |changes: Vec<Change>| {
        store
            .write_trusted(
                &who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes,
                },
                &trusted,
            )
            .unwrap();
    };
    let set = |path: &str, value: Value| Change::Set {
        path: SettingPath::parse(path).unwrap(),
        value,
    };
    edit(vec![set("web.env.TOKEN", json!("plain-token"))]);
    let generate = || {
        ["web.env.PASSWORD", "web.env.TOKEN"]
            .map(|path| set(path, json!({ "secret": { "generate": true } })))
            .to_vec()
    };
    let a = runner("a");
    let mut claimed_env = Vec::new();
    for n in 1..=2 {
        edit(generate());
        admit(&store, &who, n, &[], None).unwrap();
        let claimed = store.claim(&id(n), &a).unwrap();
        let web = claimed
            .intent
            .target
            .iter()
            .find(|spec| spec.name.as_str() == "web")
            .unwrap();
        let identity = web.container.sealed_identity.clone().unwrap();
        let opened = |key: &str| {
            let ployz_core::EnvValue::Sealed(value) = &web.container.environment[key] else {
                panic!("{:?}", web.container.environment);
            };
            let sealed = ployz_core::config::ClientSealedValue {
                sealed_for: identity.environment,
                value: value.clone(),
            };
            (value.clone(), keypair.open(&identity, &sealed).unwrap())
        };
        claimed_env.push((opened("PASSWORD"), opened("TOKEN")));
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    }
    let ((_, password), (_, token)) = &claimed_env[0];
    for secret in [password, token] {
        assert_eq!(secret.len(), 32, "{secret}");
        assert!(secret.chars().all(|c| c.is_ascii_alphabetic()), "{secret}");
    }
    assert_ne!(password, token);
    assert_eq!(
        claimed_env[0], claimed_env[1],
        "a replayed generate rotated the secret"
    );
}

#[test]
fn a_config_deploys_with_the_services_that_mount_it() {
    let (store, who) = shop();
    sentry(&store, &who);
    admit(&store, &who, 1, &[], None).unwrap();
    assert!(changed(&store, &who).is_empty());
    let a = runner("runner-a");
    let claimed = store.claim(&id(1), &a).unwrap();
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        json!(web.configs()),
        json!([{"name": "sentry/config.yml", "content": b"url: http://api:8080\n".to_vec()}])
    );
    assert_eq!(
        json!(web.config_mounts()),
        json!([{"config_name": "sentry/config.yml", "target": "/etc/sentry/config.yml",
            "uid": 0, "gid": 0, "mode": 0o444}])
    );
    let web_name = ServiceName::parse("web").unwrap();
    assert_eq!(
        claimed.intent.dependencies()[&web_name][0].service.as_str(),
        "api"
    );
    assert!(claimed.deployment.warnings.is_empty());
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let sentry_is = |n: u8| {
        nodes(&store, &who, n)
            .into_iter()
            .find(|(name, _)| name == "sentry")
            .map(|(_, outcome)| outcome)
    };
    assert_eq!(sentry_is(1), Some(NodeStatus::Pending));
    assert_eq!(configs(&store, &who), [("sentry".to_owned(), false, None)]);
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(sentry_is(1), Some(NodeStatus::Deployed));
    assert_eq!(configs(&store, &who), [("sentry".to_owned(), true, None)]);
    assert!(
        changed(&store, &who).is_empty(),
        "Applied State holds Config and mount"
    );

    admit(&store, &who, 2, &["api"], None).unwrap();
    assert_eq!(sentry_is(2), None);
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&[])))
        .unwrap();
    store.record(&id(2), &a, succeeded(&[])).unwrap();

    put_sentry(&store, &who, "url: changed\n");
    admit(&store, &who, 3, &[], None).unwrap();
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(3),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [operation("api")],
                    "failed": {"type": "operation", "operation": operation("web"), "error": {
                        "type": "machine", "action": "RemoveContainer",
                        "error": {"code": "internal", "message": "busy", "details": {}}
                    }},
                    "unexecuted": []
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(sentry_is(3), Some(NodeStatus::Failed));
    assert_eq!(changed(&store, &who), ["sentry"]);

    store
        .write(
            &who,
            &DetachConfig {
                environment: EnvironmentRef::default(),
                service: web_name,
                config: ConfigName::parse("sentry").unwrap(),
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &DeleteConfig {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("sentry").unwrap(),
            },
        )
        .unwrap();
    admit(&store, &who, 4, &[], None).unwrap();
    assert!(changed(&store, &who).is_empty());
    store.claim(&id(4), &a).unwrap();
    store
        .record(&id(4), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    assert_eq!(sentry_is(4), Some(NodeStatus::Pending));
    store.record(&id(4), &a, succeeded(&["web"])).unwrap();
    assert_eq!(sentry_is(4), Some(NodeStatus::Removed));
    assert!(changed(&store, &who).is_empty());
    assert!(configs(&store, &who).is_empty());
}

#[test]
fn a_deploy_refuses_config_that_expands_past_what_a_service_mounts() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("api.env.BIG").unwrap(),
                    value: json!("x".repeat(64 * 1024)),
                }],
            },
        )
        .unwrap();
    sentry(&store, &who);
    put_sentry(&store, &who, &"${{ api.BIG }}\n".repeat(13));

    let refused = admit(&store, &who, 1, &[], None).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert!(refused.message.contains("web"), "{}", refused.message);
    assert!(
        refused.message.contains("Config sentry"),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("768 KB"), "{}", refused.message);
}

#[test]
fn a_deployed_configs_rename_and_file_edits_discard_by_their_rows() {
    let (store, who) = shop();
    sentry(&store, &who);
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    store
        .write(
            &who,
            &RenameConfig {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("sentry").unwrap(),
                name: ConfigName::parse("errors").unwrap(),
            },
        )
        .unwrap();
    for (file, content) in [
        ("config.yml", "url: changed\n"),
        ("extra.yml", "on: true\n"),
    ] {
        store
            .write(
                &who,
                &PutConfigFile {
                    environment: EnvironmentRef::default(),
                    config: ConfigName::parse("errors").unwrap(),
                    file: ConfigFileName::parse(file).unwrap(),
                    content: content.into(),
                    mode: None,
                    uid: None,
                    gid: None,
                },
            )
            .unwrap();
    }
    let rows: Vec<(String, bool)> = diff(&store, &who)
        .changes
        .iter()
        .flat_map(|change| &change.settings)
        .map(|row| (row.path.clone(), row.can_restore))
        .collect();
    assert_eq!(
        rows,
        [
            (
                "configs.@00000000-0000-4000-8000-000000000009.name".to_owned(),
                true
            ),
            (
                "configs.@00000000-0000-4000-8000-000000000009.files.config.yml".to_owned(),
                true
            ),
            (
                "configs.@00000000-0000-4000-8000-000000000009.files.extra.yml".to_owned(),
                true
            ),
        ]
    );
    for (path, _) in &rows {
        assert_eq!(&SettingPath::parse(path).unwrap().to_string(), path);
    }
    let discard = |path: &str| {
        store.write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse(path).unwrap()),
                version: None,
            },
        )
    };
    discard(&rows[2].0).unwrap();
    discard(&rows[1].0).unwrap();
    assert_eq!(changed(&store, &who), ["errors"], "the rename stays staged");
    discard(&rows[0].0).unwrap();
    assert!(diff(&store, &who).changes.is_empty());
    assert_eq!(configs(&store, &who), [("sentry".to_owned(), true, None)]);
    assert_eq!(
        SettingPath::parse("configs.sentry.mode").unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
}

#[test]
fn a_config_deleted_while_its_deploy_is_in_flight_lists_as_a_delete() {
    let (store, who) = shop();
    sentry(&store, &who);
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .write(
            &who,
            &DetachConfig {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                config: ConfigName::parse("sentry").unwrap(),
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &DeleteConfig {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("sentry").unwrap(),
            },
        )
        .unwrap();
    let delete = Some(ReviewLifecycleKind::Delete);
    assert_eq!(
        configs(&store, &who),
        [("sentry".to_owned(), false, delete)]
    );
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(configs(&store, &who), [("sentry".to_owned(), true, delete)]);
}

fn shared_sentry(store: &ConfigStore, who: &Actor) {
    sentry(store, who);
    put_sentry(store, who, "value: old\n");
    store
        .write(
            who,
            &AttachConfig {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
                config: ConfigName::parse("sentry").unwrap(),
                dir: "/etc/sentry".into(),
            },
        )
        .unwrap();
}

#[test]
fn an_existing_shared_config_keeps_its_edit_after_a_mounter_fails() {
    let (store, who) = shop();
    shared_sentry(&store, &who);
    backend::deploy(&store, &who, "production", 1);
    put_sentry(&store, &who, "value: new\n");
    admit(&store, &who, 2, &[], None).unwrap();
    fail_api(&store, 2);

    assert_eq!(changed(&store, &who), ["sentry"]);
    assert_eq!(
        nodes(&store, &who, 2),
        [
            ("api".to_owned(), NodeStatus::Failed),
            ("web".to_owned(), NodeStatus::Deployed),
            ("sentry".to_owned(), NodeStatus::Failed),
        ]
    );
}

#[test]
fn an_existing_shared_config_waits_for_pending_mounters() {
    let (store, who) = shop();
    shared_sentry(&store, &who);
    backend::deploy(&store, &who, "production", 1);
    put_sentry(&store, &who, "value: new\n");
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    assert_eq!(
        nodes(&store, &who, 2),
        [
            ("api".to_owned(), NodeStatus::Pending),
            ("web".to_owned(), NodeStatus::Deployed),
            ("sentry".to_owned(), NodeStatus::Pending),
        ]
    );
    store.record(&id(2), &a, RunEvidence::Abandoned).unwrap();
    assert_eq!(changed(&store, &who), ["sentry"]);
}

#[test]
fn a_shared_configs_outcome_follows_its_mounters_when_an_unrelated_service_fails() {
    for confirmed_early in [false, true] {
        for (completed, unexecuted, expected) in [
            (vec!["web", "api"], vec![], NodeStatus::Deployed),
            (vec!["web"], vec!["api"], NodeStatus::NotAttempted),
        ] {
            let (store, who) = shop();
            shared_sentry(&store, &who);
            store
                .write(
                    &who,
                    &CreateService {
                        id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005")
                            .unwrap(),
                        environment: EnvironmentRef::default(),
                        name: ServiceName::parse("worker").unwrap(),
                        image: Some("nginx:1".into()),
                        template: None,
                    },
                )
                .unwrap();
            backend::deploy(&store, &who, "production", 1);
            put_sentry(&store, &who, "value: new\n");
            admit(&store, &who, 2, &[], None).unwrap();
            let a = runner("runner-a");
            store.claim(&id(2), &a).unwrap();
            store
                .record(
                    &id(2),
                    &a,
                    RunEvidence::Prepared(preview(&["web", "api", "worker"])),
                )
                .unwrap();
            if confirmed_early {
                store
                    .record(
                        &id(2),
                        &a,
                        RunEvidence::Confirmed(
                            completed
                                .iter()
                                .map(|name| ServiceName::parse(*name).unwrap())
                                .collect(),
                        ),
                    )
                    .unwrap();
            }
            store
                .record(
                    &id(2),
                    &a,
                    RunEvidence::Executed {
                        progress: Vec::new(),
                        outcome: Box::new(outcome(json!({
                            "type": "failed",
                            "completed": completed.iter().map(|name| operation(name)).collect::<Vec<_>>(),
                            "failed": {"type": "operation", "operation": operation("worker"),
                                "error": {"type": "cancelled"}},
                            "unexecuted": unexecuted.iter().map(|name| operation(name)).collect::<Vec<_>>()
                        }))),
                        removed: Vec::new(),
                    },
                )
                .unwrap();
            assert_eq!(status(&store, &who, 2), DeploymentStatus::Failed);
            assert_eq!(
                nodes(&store, &who, 2)
                    .into_iter()
                    .find(|(name, _)| name == "sentry")
                    .unwrap()
                    .1,
                expected,
            );
            let expected_changes: &[&str] = if expected == NodeStatus::Deployed {
                &[]
            } else {
                &["sentry"]
            };
            assert_eq!(changed(&store, &who), expected_changes);
        }
    }
}

#[test]
fn a_fresh_shared_config_keeps_a_confirmed_mount_valid_when_its_sibling_fails() {
    let (store, who) = shop();
    backend::deploy(&store, &who, "production", 1);
    shared_sentry(&store, &who);
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    assert_eq!(configs(&store, &who), [("sentry".to_owned(), true, None)]);
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [operation("web")],
                    "failed": {"type": "operation", "operation": operation("api"),
                        "error": {"type": "cancelled"}},
                    "unexecuted": []
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(configs(&store, &who), [("sentry".to_owned(), true, None)]);
    assert_eq!(changed(&store, &who), ["api"]);
    let plan = store.read(&who, &PlanQuery::default()).unwrap();
    assert_eq!(plan.changes[0].name, "api");
}

#[test]
fn a_narrowed_deploy_leaves_a_shared_config_staged_until_every_mounter_redeploys() {
    let (store, who) = shop();
    sentry(&store, &who);
    store
        .write(
            &who,
            &AttachConfig {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
                config: ConfigName::parse("sentry").unwrap(),
                dir: "/etc/sentry".into(),
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateConfig {
                id: ConfigId::parse("00000000-0000-4000-8000-000000000010").unwrap(),
                environment: EnvironmentRef::default(),
                name: ConfigName::parse("unmounted").unwrap(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    let a = runner("runner-a");
    let deploy = |n: u8, services: &[&str], ran: &[&str]| {
        admit(&store, &who, n, services, None).unwrap();
        let claimed = store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(ran)))
            .unwrap();
        store.record(&id(n), &a, succeeded(ran)).unwrap();
        claimed
    };
    let claimed = deploy(1, &[], &["web", "api"]);
    assert!(!claimed.input.to_string().contains("unmounted"));
    assert!(changed(&store, &who).is_empty());

    put_sentry(&store, &who, "url: changed\n");
    let restarts = |changes: Vec<ployz_store::NodeChange>| -> Vec<(String, Vec<String>)> {
        changes
            .into_iter()
            .map(|change| {
                let services = change.restarts.iter().map(ToString::to_string).collect();
                (change.name, services)
            })
            .collect()
    };
    assert_eq!(
        restarts(diff(&store, &who).changes),
        [(
            "sentry".to_owned(),
            vec!["web".to_owned(), "api".to_owned()]
        )]
    );
    let plan = |services: &[&str]| {
        let plan: ployz_store::PlanView = store
            .read(
                &who,
                &PlanQuery {
                    reapply: Vec::new(),
                    services: services
                        .iter()
                        .map(|name| ServiceName::parse(*name).unwrap())
                        .collect(),
                    ..PlanQuery::default()
                },
            )
            .unwrap();
        restarts(plan.changes)
    };
    assert_eq!(
        plan(&["web"]),
        [("sentry".to_owned(), vec!["web".to_owned()])],
        "api keeps the old file, so only web restarts"
    );
    deploy(2, &["web"], &["web"]);
    assert!(
        !nodes(&store, &who, 2)
            .iter()
            .any(|(name, _)| name == "sentry"),
        "api still runs the old file"
    );
    assert_eq!(changed(&store, &who), ["sentry"]);

    deploy(3, &[], &["web", "api"]);
    assert!(changed(&store, &who).is_empty());

    store
        .write(
            &who,
            &CreateConfig {
                id: ConfigId::parse("00000000-0000-4000-8000-000000000011").unwrap(),
                environment: EnvironmentRef::default(),
                name: ConfigName::parse("fresh").unwrap(),
                mounts: vec![ConfigMountAt {
                    service: ServiceName::parse("web").unwrap(),
                    dir: "/etc/fresh".into(),
                }],
            },
        )
        .unwrap();
    let fresh = diff(&store, &who)
        .changes
        .into_iter()
        .find(|change| change.name == "fresh")
        .unwrap();
    assert_eq!(fresh.lifecycle, ReviewLifecycleKind::Create);
    assert!(fresh.restarts.is_empty(), "a new Config restarts nothing");
}

#[test]
fn a_partial_outcome_applies_only_confirmed_nodes() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    // Recording an outcome before its preview is refused.
    assert_eq!(
        code(store.record(&id(1), &a, succeeded(&["web"]))),
        RpcErrorCode::Conflict
    );
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    // Evidence that doesn't match the preview is refused.
    assert_eq!(
        code(store.record(&id(1), &a, succeeded(&["web"]))),
        RpcErrorCode::InvalidArgument
    );
    let partial = |done: &str, failed: &str| RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [operation(done)],
            "failed": {"type": "operation", "operation": operation(failed), "error": {
                "type": "machine", "action": "RemoveContainer",
                "error": {"code": "internal", "message": "the daemon is busy", "details": {}}
            }},
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, partial("web", "api")).unwrap();
    // The mirror image counts the same, yet says something else.
    assert_eq!(
        code(store.record(&id(1), &a, partial("api", "web"))),
        RpcErrorCode::Conflict
    );
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
    // The Deployment says why, in words users read.
    let Some(ployz_store::Outcome::Executed { reason, cause, .. }) = view.deployment.outcome else {
        panic!("an executed outcome");
    };
    assert_eq!(reason.as_deref(), Some("remove Container failed"));
    assert_eq!(cause, ["the daemon is busy"]);
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Failed),
            ("web".to_owned(), NodeStatus::Deployed)
        ]
    );
    // Only `api` is still to deploy; a different outcome can't overwrite this one.
    assert_eq!(changed(&store, &who), ["api"]);
    assert_eq!(
        code(store.record(&id(1), &a, succeeded(&["web", "api"]))),
        RpcErrorCode::Conflict
    );
}

#[test]
fn a_service_that_switched_before_a_later_failure_is_deployed_though_its_old_copy_stayed() {
    let start = json!({"type": "run_container", "machine_id": "a".repeat(32), "skip_health_monitor": false,
        "spec": {"service_id": "c".repeat(32), "name": "web", "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx:1", "pull_policy": "missing"}}});
    let busy = json!({"type": "machine", "action": "RemoveContainer",
        "error": {"code": "internal", "message": "the daemon is busy", "details": {}}});
    // The runner names only the first failure, so a removal that failed beside it
    // reaches the outcome as unexecuted; its row says it failed.
    for (removal, web) in [
        (json!({"type": "pending"}), NodeStatus::Deployed),
        (json!({"type": "failed", "error": busy}), NodeStatus::Failed),
    ] {
        let (store, who) = shop();
        admit(&store, &who, 1, &[], None).unwrap();
        let a = runner("runner-a");
        store.claim(&id(1), &a).unwrap();
        let mut prepared = preview(&["web", "api", "web"]);
        prepared.operations[0].operation = serde_json::from_value(start.clone()).unwrap();
        store
            .record(&id(1), &a, RunEvidence::Prepared(prepared))
            .unwrap();
        let mut rows = progress(&[
            ("web", "alpha", json!({"type": "completed"})),
            ("api", "alpha", json!({"type": "failed", "error": busy})),
            ("web", "alpha", removal),
        ]);
        rows[0].operation = serde_json::from_value(start.clone()).unwrap();
        store
            .record(
                &id(1),
                &a,
                RunEvidence::Executed {
                    progress: RowTracker::default().changes(&rows),
                    outcome: Box::new(outcome(json!({
                        "type": "failed", "completed": [start],
                        "failed": {"type": "operation", "operation": operation("api"), "error": busy},
                        "unexecuted": [operation("web")],
                        "services": [{"service": "web", "result": "new"}, {"service": "api", "result": "old"}]
                    }))),
                    removed: Vec::new(),
                },
            )
            .unwrap();

        assert_eq!(
            nodes(&store, &who, 1),
            [
                ("api".to_owned(), NodeStatus::Failed),
                ("web".to_owned(), web)
            ]
        );
    }
}

#[test]
fn an_executed_deployment_reads_where_each_service_ended() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let ended = json!([
        {"service": "web", "result": "new"},
        {"service": "api", "result": "old"},
    ]);
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [operation("web")],
                    "failed": {"type": "operation", "operation": operation("api"),
                        "error": {"type": "cancelled"}},
                    "unexecuted": [], "services": ended
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(
        serde_json::to_value(&view).unwrap()["outcome"]["services"],
        ended
    );
}

fn progress(rows: &[(&str, &str, Value)]) -> Vec<OperationRow> {
    serde_json::from_value(Value::Array(
        rows.iter()
            .enumerate()
            .map(|(index, (service, server, status))| {
                json!({
                    "index": index, "machine_id": server.chars().next().unwrap().to_string().repeat(32),
                    "machine_name": server, "service_name": service,
                    "operation": operation(service), "status": status
                })
            })
            .collect(),
    ))
    .unwrap()
}

fn waiting(elapsed_ms: u64) -> Value {
    json!({"type": "running", "phase": {
        "type": "waiting_for_health", "container_id": "c".repeat(64),
        "elapsed_ms": elapsed_ms, "deadline_ms": 60_000
    }})
}

fn rows(store: &ConfigStore, who: &Actor, n: u8) -> Vec<(String, Vec<ServerRow>)> {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| (node.node.name().to_owned(), node.rows))
        .collect()
}

/// Row `web` on Server alpha entering each of `states`, execution `exec`'s changes
/// numbered from `first`, all in second 10.
fn changes(exec: &str, states: &[RowState], first: u64) -> Vec<ServerProgress> {
    states
        .iter()
        .zip(first..)
        .map(|(state, seq)| ServerProgress {
            service: ServiceName::parse("web").unwrap(),
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            server: "alpha".into(),
            state: state.clone(),
            stopped: false,
            at: Some(10),
            exec: Some(exec.into()),
            seq: Some(seq),
        })
        .collect()
}

/// Deployment 1 of `web`, claimed by runner-a and prepared.
fn running_web() -> (ConfigStore, Actor, RunnerId) {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    (store, who, a)
}

#[test]
fn a_row_back_in_a_state_within_the_same_second_keeps_every_change() {
    let (store, who, a) = running_web();
    let starting = RowState::Running {
        phase: RowPhase::Starting,
        serving: false,
        wait: None,
    };
    let hook = RowState::Running {
        phase: RowPhase::WaitingForHook,
        serving: false,
        wait: None,
    };
    // A fast pre-deploy hook on the same Server: starting, the hook, starting again.
    let batch = changes("a", &[starting.clone(), hook, starting.clone()], 1);
    store
        .record(&id(1), &a, RunEvidence::Progress(batch.clone()))
        .unwrap();
    let row = rows(&store, &who, 1)[0].1[0].clone();
    assert_eq!(row.state, starting);
    assert_eq!(row.history.as_ref().map(Vec::len), Some(3));
    store
        .record(&id(1), &a, RunEvidence::Progress(batch))
        .unwrap();
    assert_eq!(rows(&store, &who, 1)[0].1[0], row);
}

#[test]
fn a_second_execution_of_the_same_runner_records_its_own_changes() {
    let (store, who, a) = running_web();
    let state = |phase| RowState::Running {
        phase,
        serving: false,
        wait: None,
    };
    let first = changes(
        "a",
        &[
            state(RowPhase::Starting),
            state(RowPhase::CreatingContainer),
            state(RowPhase::WaitingForHealth),
        ],
        1,
    );
    store
        .record(&id(1), &a, RunEvidence::Progress(first))
        .unwrap();
    // Another execution under the same runner numbers its changes from 1 again.
    let second = changes(
        "b",
        &[state(RowPhase::WaitingForSwitch), RowState::Completed],
        1,
    );
    store
        .record(&id(1), &a, RunEvidence::Progress(second.clone()))
        .unwrap();
    let row = rows(&store, &who, 1)[0].1[0].clone();
    assert_eq!(row.state, RowState::Completed);
    assert_eq!(row.history.as_ref().map(Vec::len), Some(5));
    store
        .record(&id(1), &a, RunEvidence::Progress(second))
        .unwrap();
    assert_eq!(rows(&store, &who, 1)[0].1[0], row);
}

#[test]
fn a_replay_after_another_execution_moved_the_row_on_leaves_it_there() {
    let (store, who, a) = running_web();
    let state = |phase| RowState::Running {
        phase,
        serving: false,
        wait: None,
    };
    let starting = changes("a", &[state(RowPhase::Starting)], 1);
    store
        .record(&id(1), &a, RunEvidence::Progress(starting))
        .unwrap();
    // B records the state the row already holds; its reply is lost.
    let same = changes("b", &[state(RowPhase::Starting)], 1);
    store
        .record(&id(1), &a, RunEvidence::Progress(same.clone()))
        .unwrap();
    let health = changes("a", &[state(RowPhase::WaitingForHealth)], 2);
    store
        .record(&id(1), &a, RunEvidence::Progress(health))
        .unwrap();
    let row = rows(&store, &who, 1)[0].1[0].clone();
    store
        .record(&id(1), &a, RunEvidence::Progress(same))
        .unwrap();
    assert_eq!(rows(&store, &who, 1)[0].1[0], row);
    assert_eq!(row.state, state(RowPhase::WaitingForHealth));
}

#[test]
fn final_progress_and_known_outcome_are_recorded_together() {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let RunEvidence::Executed {
        outcome, removed, ..
    } = succeeded(&["web"])
    else {
        unreachable!()
    };
    let evidence = RunEvidence::Executed {
        outcome,
        removed,
        progress: RowTracker::default().changes(&progress(&[(
            "web",
            "alpha",
            json!({"type": "completed"}),
        )])),
    };
    store.record(&id(1), &a, evidence.clone()).unwrap();
    store.record(&id(1), &a, evidence).unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Applied);
    assert_eq!(
        nodes(&store, &who, 1),
        [("web".to_owned(), NodeStatus::Deployed)]
    );
    let original = rows(&store, &who, 1);
    assert_eq!(original[0].1[0].state, RowState::Completed);
    assert!(original[0].1[0].finished_at.is_some());
    admit(&store, &who, 2, &["web"], None).unwrap();
    store.claim(&id(2), &runner("runner-b")).unwrap();
    assert_eq!(rows(&store, &who, 1), original);
}

#[test]
fn terminal_progress_refusal_rolls_back_and_the_known_outcome_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let (store, who) =
        shop_in(ConfigStore::open(&format!("sqlite:{}", path.display()), backend::key()).unwrap());
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let mut evidence = succeeded(&["web"]);
    let RunEvidence::Executed {
        progress: final_rows,
        ..
    } = &mut evidence
    else {
        unreachable!()
    };
    *final_rows =
        RowTracker::default().changes(&progress(&[("web", "alpha", json!({"type":"completed"}))]));
    let sql = rusqlite::Connection::open(path).unwrap();
    sql.execute_batch("CREATE TRIGGER refuse_progress BEFORE INSERT ON config_deployment_row BEGIN SELECT RAISE(ABORT, 'injected Store failure'); END;").unwrap();
    assert!(store.record(&id(1), &a, evidence.clone()).is_err());
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Running);
    assert!(rows(&store, &who, 1)[0].1.is_empty());
    assert_ne!(nodes(&store, &who, 1)[0].1, NodeStatus::Deployed);
    sql.execute_batch("DROP TRIGGER refuse_progress").unwrap();
    store.record(&id(1), &a, evidence).unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Applied);
    assert_eq!(nodes(&store, &who, 1)[0].1, NodeStatus::Deployed);
    assert_eq!(rows(&store, &who, 1)[0].1[0].state, RowState::Completed);
}

#[test]
fn an_unattempted_row_has_no_start_time() {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    let mut tracker = RowTracker::default();
    for state in ["pending", "unexecuted"] {
        store
            .record(
                &id(1),
                &a,
                RunEvidence::Progress(tracker.changes(&progress(&[(
                    "web",
                    "alpha",
                    json!({"type": state}),
                )]))),
            )
            .unwrap();
    }
    let row = &rows(&store, &who, 1)[0].1[0];
    assert_eq!(row.state, RowState::NotAttempted);
    assert_eq!(row.started_at, None);
    assert!(row.finished_at.is_some());
}

#[test]
fn failed_rows_use_the_failed_operations_container() {
    let mut tracker = RowTracker::default();
    tracker.changes(&progress(&[
        ("web", "alpha", json!({"type": "running", "phase": {"type":"waiting_for_hook", "container_id":"a".repeat(64), "elapsed_ms":0,"deadline_ms":1000}})),
        ("web", "alpha", json!({"type":"pending"})),
    ]));
    let failed = json!({"type":"failed","error":{"type":"machine","action":"CreateContainer","error":{"code":"internal","message":"create failed","details":{}}}});
    let changed = tracker.changes(&progress(&[
        ("web", "alpha", json!({"type":"completed"})),
        ("web", "alpha", failed.clone()),
    ]));
    assert_eq!(
        tracker.container(&changed[0]),
        None,
        "the successful hook's Container is unrelated"
    );
    let mut tracker = RowTracker::default();
    tracker.changes(&progress(&[("web", "alpha", waiting(0))]));
    let mut inspect_failed = failed;
    inspect_failed["error"]["action"] = json!("InspectContainer");
    let changed = tracker.changes(&progress(&[("web", "alpha", inspect_failed)]));
    assert_eq!(
        tracker.container(&changed[0]),
        Some("c".repeat(64).parse().unwrap())
    );
}

#[test]
fn replacement_failure_logs_follow_the_old_or_new_container_that_failed() {
    let replacement: ployz_core::DeployOperation = serde_json::from_value(json!({
        "type":"replace_container", "machine_id":"a".repeat(32), "old_container_id":"b".repeat(64),
        "spec":{"service_id":"a".repeat(32),"name":"web","mode":{"mode":"replicated","replicas":1},"container":{"image":"nginx:1","pull_policy":"missing"}},
        "skip_health_monitor": false
    })).unwrap();
    for (phase, action, expected) in [
        ("stopping_container", "StopContainer", Some("b")),
        ("removing_container", "RemoveContainer", Some("b")),
        ("removing_container", "InspectContainer", Some("b")),
        ("creating_container", "CreateContainer", None),
        ("starting_container", "StartContainer", None),
    ] {
        let mut tracker = RowTracker::default();
        let mut snapshot = progress(&[("web", "alpha", waiting(0))]);
        snapshot[0].operation = replacement.clone();
        tracker.changes(&snapshot);
        snapshot[0].status =
            serde_json::from_value(json!({"type":"running","phase":{"type":phase}})).unwrap();
        tracker.changes(&snapshot);
        snapshot[0].status = serde_json::from_value(json!({"type":"failed","error":{"type":"machine","action":action,"error":{"code":"internal","message":"failed","details":{}}}})).unwrap();
        let changed = tracker.changes(&snapshot);
        assert_eq!(
            tracker.container(&changed[0]),
            expected.map(|id| id.repeat(64).parse().unwrap()),
            "{phase} {action}"
        );
    }
}

#[test]
fn dependency_and_hook_failures_keep_nested_rpc_causes() {
    let rpc = json!({"code":"unavailable","message":"Observation failed","details":{},"cause":["transport unavailable","connection refused"]});
    for (error, expected) in [
        (
            json!({"type":"dependency_health","dependency":"shop-production/api","failure":{"type":"observation","error":rpc}}),
            vec![
                "Container observation failed",
                "Observation failed",
                "transport unavailable",
                "connection refused",
            ],
        ),
        (
            json!({"type":"hook","container_id":"a".repeat(64),"failure":{"type":"timed_out","stop_error":rpc}}),
            vec![
                "timed out",
                "Stopping the hook failed",
                "Observation failed",
                "transport unavailable",
                "connection refused",
            ],
        ),
    ] {
        let error: ExecutionError = serde_json::from_value(error).unwrap();
        assert_eq!(ployz_store::Failure::of(&error, &[]).cause, expected);
    }
}

#[test]
fn deployment_rows_record_state_changes_once() {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let mut tracker = RowTracker::default();
    let mut writes = 0;
    let mut observe = |status: Value| {
        let changed = tracker.changes(&progress(&[("web", "alpha", status)]));
        if !changed.is_empty() {
            writes += 1;
            store
                .record(&id(1), &a, RunEvidence::Progress(changed))
                .unwrap();
        }
    };
    observe(json!({"type": "pending"}));
    for elapsed in (0..=30_000).step_by(500) {
        observe(waiting(elapsed));
    }
    observe(json!({"type": "completed"}));
    assert_eq!(writes, 3, "pending, waiting for health, completed");
    let [(web, row)] = &rows(&store, &who, 1)[..] else {
        panic!("one node");
    };
    assert_eq!(web, "web");
    let [row] = &row[..] else {
        panic!("one row per Server");
    };
    assert_eq!(
        (row.server.as_str(), &row.state),
        ("alpha", &RowState::Completed)
    );
    assert!(row.started_at.is_some() && row.finished_at.is_some());
}

#[test]
fn a_row_history_lists_every_state_change_and_keeps_recurring_phases() {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let compensating = json!({"type": "running", "phase": {"type": "compensating"}});
    let mut tracker = RowTracker::default();
    for status in [
        json!({"type": "pending"}),
        waiting(0),
        waiting(500),
        compensating,
        waiting(0),
    ] {
        let changes = tracker.changes(&progress(&[("web", "alpha", status)]));
        store
            .record(&id(1), &a, RunEvidence::Progress(changes))
            .unwrap();
    }
    let health = RowState::Running {
        phase: RowPhase::WaitingForHealth,
        serving: false,
        wait: None,
    };
    let history = || {
        let view = rows(&store, &who, 1);
        let history = view[0].1[0].history.clone().unwrap();
        assert!(history.windows(2).all(|pair| pair[0].at <= pair[1].at));
        history
            .into_iter()
            .map(|entry| entry.state)
            .collect::<Vec<_>>()
    };
    let expected = vec![
        RowState::Pending,
        health.clone(),
        RowState::Running {
            phase: RowPhase::Compensating,
            serving: false,
            wait: None,
        },
        health,
    ];
    assert_eq!(history(), expected);

    let again = RowTracker::default().changes(&progress(&[("web", "alpha", waiting(900))]));
    store
        .record(&id(1), &a, RunEvidence::Progress(again))
        .unwrap();
    assert_eq!(
        history(),
        expected,
        "re-recording the current state adds nothing"
    );
}

#[test]
fn settling_a_run_ends_each_unfinished_history_at_its_finish_time() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let error = json!({
        "type": "machine", "action": "RemoveContainer",
        "error": {"code": "internal", "message": "disk failure", "details": {}}
    });
    let changes = RowTracker::default().changes(&progress(&[
        ("web", "alpha", json!({"type": "failed", "error": error})),
        ("api", "beta", waiting(0)),
    ]));
    store
        .record(&id(1), &a, RunEvidence::Progress(changes))
        .unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [],
                    "failed": {"type": "operation", "operation": operation("web"), "error": error},
                    "unexecuted": [operation("api")]
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    let view = rows(&store, &who, 1);
    let row = |service: &str| {
        view.iter()
            .find(|(name, _)| name == service)
            .map(|(_, rows)| rows[0].clone())
            .unwrap()
    };
    let web = row("web");
    let [failed] = &web.history.unwrap()[..] else {
        panic!("one state");
    };
    assert!(
        matches!(&failed.state, RowState::Failed { cause, log: None, .. } if cause == &["disk failure"]),
        "the log stays on the row, out of history"
    );
    assert!(web.state != failed.state, "the row itself keeps its log");
    let api = row("api");
    let states: Vec<_> = api
        .history
        .as_ref()
        .unwrap()
        .iter()
        .map(|entry| (entry.state.clone(), Some(entry.at)))
        .collect();
    assert_eq!(
        states,
        [
            (
                RowState::Running {
                    phase: RowPhase::WaitingForHealth,
                    serving: false,
                    wait: None,
                },
                api.started_at
            ),
            (RowState::NotAttempted, api.finished_at),
        ]
    );
}

#[test]
fn terminal_row_retries_preserve_the_recorded_clocks() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let error = json!({
        "type": "machine", "action": "RemoveContainer",
        "error": {"code": "internal", "message": "disk failure", "details": {}}
    });
    let changes = RowTracker::default().changes(&progress(&[
        ("web", "alpha", json!({"type": "completed"})),
        ("web", "beta", json!({"type": "failed", "error": error})),
        ("web", "charlie", json!({"type": "unexecuted"})),
    ]));
    store
        .record(&id(1), &a, RunEvidence::Progress(changes.clone()))
        .unwrap();
    let age_clocks = "UPDATE config_deployment_row SET \
        started = CASE WHEN started IS NULL THEN NULL ELSE 123 END, finished = 124";
    if let Some(path) = url.strip_prefix("sqlite:") {
        rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch(age_clocks)
            .unwrap();
    } else {
        postgres::Client::connect(&url, postgres::NoTls)
            .unwrap()
            .batch_execute(age_clocks)
            .unwrap();
    }
    let original = rows(&store, &who, 1);
    assert_eq!(original[0].1.len(), 3);
    assert_eq!(original[0].1[0].state, RowState::Completed);
    assert!(matches!(original[0].1[1].state, RowState::Failed { .. }));
    assert_eq!(original[0].1[2].state, RowState::NotAttempted);
    assert!(original[0].1.iter().all(|row| row.finished_at == Some(124)));
    assert_eq!(original[0].1[2].started_at, None);
    store
        .record(&id(1), &a, RunEvidence::Progress(changes.clone()))
        .unwrap();
    assert_eq!(rows(&store, &who, 1), original);
    let finished = RunEvidence::Executed {
        progress: changes,
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [],
            "failed": {"type": "operation", "operation": operation("web"), "error": error},
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, finished.clone()).unwrap();
    assert_eq!(rows(&store, &who, 1), original);
    store.record(&id(1), &a, finished).unwrap();
    assert_eq!(rows(&store, &who, 1), original);
}

#[test]
fn a_failed_row_keeps_its_cause_chain_and_unfinished_rows_end_not_attempted() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let error = json!({
        "type": "machine", "action": "RemoveContainer",
        "error": {"code": "internal", "message": "the daemon is busy", "details": {},
                  "cause": ["connection refused"]}
    });
    let mut tracker = RowTracker::default();
    for snapshot in [
        progress(&[
            ("web", "alpha", json!({"type": "pending"})),
            ("api", "beta", json!({"type": "pending"})),
        ]),
        progress(&[
            ("web", "alpha", json!({"type": "failed", "error": error})),
            ("api", "beta", json!({"type": "pending"})),
        ]),
    ] {
        store
            .record(
                &id(1),
                &a,
                RunEvidence::Progress(tracker.changes(&snapshot)),
            )
            .unwrap();
    }
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [],
                    "failed": {"type": "operation", "operation": operation("web"), "error": error},
                    "unexecuted": [operation("api")]
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    let states: Vec<(String, String, RowState)> = rows(&store, &who, 1)
        .into_iter()
        .flat_map(|(node, rows)| {
            rows.into_iter()
                .map(move |row| (node.clone(), row.server, row.state))
        })
        .collect();
    assert_eq!(
        states,
        [
            ("api".to_owned(), "beta".to_owned(), RowState::NotAttempted),
            (
                "web".to_owned(),
                "alpha".to_owned(),
                RowState::Failed {
                    reason: "remove Container failed".into(),
                    cause: vec!["the daemon is busy".into(), "connection refused".into()],
                    step: Some(FailedAt::Remove),
                    log: Some(LogText::Withheld {
                        why: Withheld::Unanswered
                    }),
                    unanswered: false,
                    out_of_memory: None,
                    stopped_by: StoppedBy::Nothing,
                }
            ),
        ]
    );
}

#[test]
fn mounted_resource_rows_keep_distinct_machines_and_failed_mounting_services() {
    for (resource, api_status) in ["data", "sentry"].into_iter().flat_map(|resource| {
        [
            json!({"type": "completed"}),
            json!({"type": "pending"}),
            waiting(1_000),
        ]
        .map(|status| (resource, status))
    }) {
        let api_finished = api_status["type"] == "completed";
        let (store, who) = shop();
        if resource == "data" {
            store
                .write(
                    &who,
                    &ployz_store::CreateVolume {
                        id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005")
                            .unwrap(),
                        environment: EnvironmentRef::default(),
                        name: ployz_store::VolumeName::parse("data").unwrap(),
                        storage: ployz_core::config::VolumeKind::Docker {},
                        shared_writes: true,
                        storage_locked: false,
                        restored_from: None,
                        mounts: ["web", "api"]
                            .into_iter()
                            .map(|service| ployz_store::Mount {
                                service: ServiceName::parse(service).unwrap(),
                                path: "/data".into(),
                            })
                            .collect(),
                    },
                )
                .unwrap();
        } else {
            sentry(&store, &who);
            store
                .write(
                    &who,
                    &AttachConfig {
                        environment: EnvironmentRef::default(),
                        service: ServiceName::parse("api").unwrap(),
                        config: ConfigName::parse("sentry").unwrap(),
                        dir: "/etc/sentry".into(),
                    },
                )
                .unwrap();
        }
        admit(&store, &who, 1, &[], None).unwrap();
        let a = runner("runner-a");
        store.claim(&id(1), &a).unwrap();
        store
            .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        let mut snapshot = progress(&[
            ("api", "alpha", api_status),
            (
                "web",
                "alpha",
                json!({"type": "failed", "error": {
                    "type": "machine", "action": "RemoveContainer",
                    "error": {"code": "internal", "message": "disk failure", "details": {}}
                }}),
            ),
            ("web", "beta", waiting(5_000)),
        ]);
        for row in &mut snapshot {
            row.machine_name = Some("same-name".parse().unwrap());
        }
        let mut changes = RowTracker::default().changes(&snapshot);
        for row in &mut changes {
            if let RowState::Failed { log, .. } = &mut row.state {
                *log = Some(LogText::Shown(LogExcerpt::scrub(
                    ["alpha disk log\n".to_owned()],
                    &SealedValues::none(),
                    LineCap::default(),
                )));
            }
        }
        store
            .record(&id(1), &a, RunEvidence::Progress(changes))
            .unwrap();
        let deployment = store
            .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
            .unwrap();
        let serialized = serde_json::to_value(&deployment).unwrap();
        for name in ["web", resource] {
            let node = serialized["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["name"] == name)
                .unwrap();
            let actual: Vec<_> = node["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    json!({
                        "machine_id": row["machine_id"], "server": row["server"],
                        "state": row["state"], "phase": row["phase"],
                        "reason": row["reason"], "cause": row["cause"], "step": row["step"],
                        "log": row["log"]
                    })
                })
                .collect();
            assert_eq!(
                actual,
                [
                    json!({
                        "machine_id": snapshot[1].machine_id, "server": "same-name",
                        "state": "failed", "phase": null,
                        "reason": "remove Container failed", "cause": ["disk failure"],
                        "step": "remove",
                        "log": {"status": "shown", "lines": ["alpha disk log"], "cut": false, "redacted": 0}
                    }),
                    json!({
                        "machine_id": snapshot[2].machine_id, "server": "same-name",
                        "state": "running", "phase": "waiting_for_health",
                        "reason": null, "cause": null, "step": null, "log": null
                    })
                ]
            );
        }
        let view = rows(&store, &who, 1);
        let volume = &view.iter().find(|(name, _)| name == resource).unwrap().1;
        assert_eq!(volume.len(), 2, "Machine names are not identities");
        assert!(volume.iter().all(|row| row.server == "same-name"));
        assert!(volume.iter().any(
            |row| matches!(&row.state, RowState::Failed { cause, .. } if cause == &["disk failure"])
        ));
        assert!(volume.iter().any(|row| row.state
            == RowState::Running {
                phase: RowPhase::WaitingForHealth,
                serving: false,
                wait: None,
            }));
        assert!(volume.iter().all(|row| row.started_at.is_some()));
        assert!(
            volume.iter().all(|row| row.history.is_none()),
            "merged resource rows carry no history"
        );
        let web = &view.iter().find(|(name, _)| name == "web").unwrap().1;
        assert!(web.iter().all(|row| row.history.is_some()));
        assert_eq!(
            volume
                .iter()
                .filter(|row| row.finished_at.is_some())
                .count(),
            usize::from(api_finished)
        );
    }
}

#[test]
fn deployment_rows_require_identity_but_older_node_outcomes_need_no_rows() {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let snapshot = progress(&[("web", "alpha", json!({"type": "completed"}))]);
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Progress(RowTracker::default().changes(&snapshot)),
        )
        .unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    let mut node = serde_json::to_value(&view.nodes[0]).unwrap();
    let round_trip: ployz_store::NodeOutcome = serde_json::from_value(node.clone()).unwrap();
    assert_eq!(round_trip.rows[0].machine_id, snapshot[0].machine_id);
    node["rows"][0]
        .as_object_mut()
        .unwrap()
        .remove("machine_id");
    assert!(serde_json::from_value::<ployz_store::NodeOutcome>(node.clone()).is_err());
    node["rows"][0]["machine_id"] = json!("same-name");
    assert!(serde_json::from_value::<ployz_store::NodeOutcome>(node.clone()).is_err());
    node.as_object_mut().unwrap().remove("rows");
    let older: ployz_store::NodeOutcome = serde_json::from_value(node).unwrap();
    assert!(older.rows.is_empty());
    assert_eq!(older.node, round_trip.node);
    assert_eq!(older.outcome, round_trip.outcome);
}

#[test]
fn forgetting_the_cluster_leaves_unfinished_rows_unknown() {
    let (store, who) = shop();
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Progress(RowTracker::default().changes(&progress(&[
                ("web", "alpha", json!({"type":"completed"})),
                ("web", "beta", waiting(0)),
                ("web", "delta", json!({"type":"pending"})),
            ]))),
        )
        .unwrap();
    store
        .system(
            &who.organization,
            &ployz_store::SystemEvent::ClusterForgotten,
            &Trusted::default(),
        )
        .unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Cancelled);
    let row = &rows(&store, &who, 1)[0].1;
    assert_eq!(
        row.iter().map(|row| &row.state).collect::<Vec<_>>(),
        [&RowState::Completed, &RowState::Unknown, &RowState::Unknown]
    );
    assert!(row[0].finished_at.is_some());
    assert_eq!(row[1].finished_at, None);
    assert_eq!(row[2].started_at, None);
    assert_eq!(
        code(store.record(&id(1), &a, RunEvidence::Alive)),
        RpcErrorCode::Conflict
    );
}

#[test]
fn a_lost_runners_unfinished_rows_read_unknown() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    let mut tracker = RowTracker::default();
    let snapshot = progress(&[
        ("web", "alpha", json!({"type": "completed"})),
        ("web", "beta", waiting(5_000)),
        ("web", "delta", json!({"type": "pending"})),
    ]);
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Progress(tracker.changes(&snapshot)),
        )
        .unwrap();
    let running = |store: &ConfigStore| -> Vec<(String, RowState)> {
        rows(store, &who, 1)
            .into_iter()
            .flat_map(|(_, rows)| rows.into_iter().map(|row| (row.server, row.state)))
            .collect()
    };
    assert_eq!(
        running(&store)[1],
        (
            "beta".to_owned(),
            RowState::Running {
                phase: RowPhase::WaitingForHealth,
                serving: false,
                wait: None,
            }
        )
    );
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-b")).unwrap();
    assert_eq!(
        running(&store),
        [
            ("alpha".to_owned(), RowState::Completed),
            ("beta".to_owned(), RowState::Unknown),
            ("delta".to_owned(), RowState::Unknown),
        ]
    );
}

#[test]
fn nothing_executed_applies_nothing() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::NotExecuted("No Server answered".into()),
        )
        .unwrap();
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::NotAttempted),
            ("web".to_owned(), NodeStatus::NotAttempted)
        ]
    );
    assert_eq!(changed(&store, &who), ["api", "web"]);
}

/// #3275: a Deploy saves Working State before it runs. When it runs nothing, the save
/// still holds its changes, and the review says they never ran.
#[test]
fn a_save_whose_deploy_ran_nothing_is_marked_in_the_review() {
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["api", "web"]))
        .unwrap();
    assert!(!diff(&store, &who).saved_ran_nothing);

    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &a).unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::NotExecuted("Storage capacity is unknown".into()),
        )
        .unwrap();
    assert!(diff(&store, &who).saved_ran_nothing);

    let discarded = store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: None,
                version: None,
            },
        )
        .unwrap();
    assert!(discarded.saved_ran_nothing);
    // Saved #2 still holds the change, so it stays reviewable; the mark says it never ran.
    let view = diff(&store, &who);
    assert!(view.changes.is_empty());
    let setting = &view.draft_changes[0].settings[0];
    assert_eq!(
        (
            setting.path.as_str(),
            setting.before.clone(),
            setting.after.clone()
        ),
        ("web.replicas", json!(3), json!(1))
    );
    assert!(view.saved_ran_nothing);

    // Deploying it again, and it running, clears the mark.
    admit(&store, &who, 3, &[], None).unwrap();
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(3), &a, succeeded(&["api", "web"]))
        .unwrap();
    assert!(!diff(&store, &who).saved_ran_nothing);
}

#[test]
fn admission_replays_supersedes_and_checks_the_reviewed_version() {
    let (store, who) = shop();
    let first = admit(&store, &who, 1, &[], None).unwrap();
    assert_eq!(admit(&store, &who, 1, &[], None).unwrap(), first);
    assert_eq!(
        code(admit(&store, &who, 1, &["web"], None)),
        RpcErrorCode::Conflict
    );

    // The newest admission replaces the pending one.
    let reviewed = diff(&store, &who).version;
    set_replicas(&store, &who, "web", 2);
    let stale = admit(&store, &who, 2, &[], Some(reviewed)).unwrap_err();
    assert_eq!(stale.code, RpcErrorCode::Conflict);
    assert!(stale.details.get("diff").is_some());
    let second = admit(&store, &who, 2, &[], Some(diff(&store, &who).version)).unwrap();
    assert_eq!((second.number, second.saved), (Some(2), Revision(2)));
    assert_eq!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
            .unwrap()
            .deployment
            .status,
        DeploymentStatus::Superseded
    );
    assert_eq!(
        code(store.claim(&id(1), &runner("runner-a"))),
        RpcErrorCode::Conflict
    );
}

#[test]
fn a_new_runner_leaves_the_replaced_deployment_unknown() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-b")).unwrap();
    let replaced = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(replaced.deployment.status, DeploymentStatus::Unknown);
    assert!(
        replaced
            .nodes
            .iter()
            .all(|node| node.outcome == NodeStatus::Unknown)
    );
    assert_eq!(
        code(store.record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))),
        RpcErrorCode::Conflict
    );
}

#[test]
fn a_claim_names_the_runs_of_its_environment_that_can_no_longer_act() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-b")).unwrap();
    admit(&store, &who, 3, &[], None).unwrap();
    let c = runner("runner-c");

    let claimed = store.claim(&id(3), &c).unwrap();

    assert_eq!(
        claimed.ended_runs,
        std::collections::BTreeSet::from([id(1), id(2)])
    );
    // One queued since may still run, so claiming again doesn't name it.
    admit(&store, &who, 4, &[], None).unwrap();
    let again = store.claim(&id(3), &c).unwrap();
    assert_eq!(
        again.ended_runs,
        std::collections::BTreeSet::from([id(1), id(2)])
    );
}

#[test]
fn a_taken_over_run_moves_only_what_it_confirmed_into_applied_state() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let b = runner("runner-b");
    store.claim(&id(2), &b).unwrap();
    // api finished after the last confirmation, but another runner owns the Environment now.
    let interrupted = RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "interrupted",
            "completed": [operation("web"), operation("api")],
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, interrupted).unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Unknown);
    // With nothing in flight, the diff is against Applied State alone.
    store
        .record(&id(2), &b, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    assert_eq!(changed(&store, &who), ["api"]);
}

fn cancel(store: &ConfigStore, who: &Actor, n: u8) -> Result<DeploymentSummary, RpcError> {
    store.write(who, &Cancel { deployment: id(n) })
}

fn status(store: &ConfigStore, who: &Actor, n: u8) -> DeploymentStatus {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .deployment
        .status
}

#[test]
fn a_cancelled_queued_deployment_never_runs() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let other = Actor::system(OrganizationId::parse("other").unwrap());
    assert_eq!(code(cancel(&store, &other, 1)), RpcErrorCode::NotFound);
    assert_eq!(
        cancel(&store, &who, 1).unwrap().status,
        DeploymentStatus::Cancelled
    );
    // Cancelling again changes nothing; its runner finds nothing to run.
    assert_eq!(
        cancel(&store, &who, 1).unwrap().status,
        DeploymentStatus::Cancelled
    );
    assert_eq!(
        code(store.claim(&id(1), &runner("runner-a"))),
        RpcErrorCode::Conflict
    );
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::NotAttempted),
            ("web".to_owned(), NodeStatus::NotAttempted)
        ]
    );
    assert_eq!(changed(&store, &who), ["api", "web"]);
}

#[test]
fn a_cancelled_running_deployment_keeps_its_confirmed_node_outcomes() {
    let (store, who) = shop();
    let a = runner("runner-a");
    let stopped_by = |n: u8, error: serde_json::Value| {
        admit(&store, &who, n, &[], None).unwrap();
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        assert_eq!(
            cancel(&store, &who, n).unwrap().status,
            DeploymentStatus::Cancelling
        );
        // Its runner stops it partway and records what ran.
        let stopped = RunEvidence::Executed {
            progress: Vec::new(),
            outcome: Box::new(outcome(json!({
                "type": "failed", "completed": [operation("web")],
                "failed": {"type": "operation", "operation": operation("api"), "error": error},
                "unexecuted": []
            }))),
            removed: Vec::new(),
        };
        store.record(&id(n), &a, stopped).unwrap();
        assert_eq!(status(&store, &who, n), DeploymentStatus::Cancelled);
        assert_eq!(
            nodes(&store, &who, n),
            [
                ("api".to_owned(), NodeStatus::Failed),
                ("web".to_owned(), NodeStatus::Deployed)
            ]
        );
        (
            cancelled_nodes(&store, &who, n),
            outcome_cancelled(&store, &who, n),
        )
    };
    assert_eq!(
        stopped_by(1, json!({"type": "cancelled"})),
        (vec!["api".to_owned()], true),
        "the reason only repeats the cancel"
    );
    assert_eq!(changed(&store, &who), ["api"]);
    assert_eq!(
        stopped_by(
            2,
            json!({
                "type": "machine", "action": "CreateContainer",
                "error": {"code": "internal", "message": "no space left on device", "details": {}}
            })
        ),
        (Vec::<String>::new(), false),
        "work that failed on its own stays failed, even once cancelled"
    );
}

fn create_error() -> Value {
    json!({
        "type": "machine", "action": "CreateContainer",
        "error": {"code": "internal", "message": "no space left on device", "details": {}}
    })
}

#[test]
fn a_copy_restored_after_another_service_failed_is_not_cancelled() {
    let (store, who) = shop();
    let a = runner("runner-a");
    let restored_after = |n: u8, failed: &str| {
        admit(&store, &who, n, &[], None).unwrap();
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        let error = |service: &str| {
            if service == "api" {
                create_error()
            } else {
                json!({"type": "cancelled"})
            }
        };
        let unexecuted = if failed == "api" { "web" } else { "api" };
        let executed = RunEvidence::Executed {
            progress: RowTracker::default().changes(&progress(&[
                (
                    "web",
                    "alpha",
                    json!({"type": "failed", "error": error("web")}),
                ),
                (
                    "api",
                    "alpha",
                    json!({"type": "failed", "error": error("api")}),
                ),
            ])),
            outcome: Box::new(outcome(json!({
                "type": "failed", "completed": [],
                "failed": {"type": "operation", "operation": operation(failed), "error": error(failed)},
                "unexecuted": [operation(unexecuted)]
            }))),
            removed: Vec::new(),
        };
        store.record(&id(n), &a, executed).unwrap();
        assert_eq!(status(&store, &who, n), DeploymentStatus::Failed);
        let web = rows(&store, &who, n)
            .into_iter()
            .find(|(node, _)| node == "web")
            .unwrap();
        assert!(
            matches!(
                web.1[0].state,
                RowState::Failed {
                    stopped_by: StoppedBy::Nothing,
                    ..
                }
            ),
            "nobody cancelled it: {:?}",
            web.1[0].state
        );
        cancelled_nodes(&store, &who, n)
    };
    for (n, failed) in [(1, "api"), (2, "web")] {
        assert!(restored_after(n, failed).is_empty(), "{failed} first");
    }
}

fn web_row(store: &ConfigStore, who: &Actor) -> ServerRow {
    rows(store, who, 1)
        .into_iter()
        .find(|(node, _)| node == "web")
        .unwrap()
        .1
        .remove(0)
}

#[test]
fn a_real_failure_after_a_cancel_on_the_same_service_reads_failed_on_its_row_and_node() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "web"])))
        .unwrap();
    cancel(&store, &who, 1).unwrap();
    let cancelled = json!({"type": "failed", "error": {"type": "cancelled"}});
    let mut tracker = RowTracker::default();
    let first = tracker.changes(&progress(&[
        ("web", "alpha", cancelled.clone()),
        ("web", "alpha", waiting(5_000)),
    ]));
    store
        .record(&id(1), &a, RunEvidence::Progress(first))
        .unwrap();
    let state = &web_row(&store, &who).state;
    assert!(
        matches!(
            state,
            RowState::Failed {
                stopped_by: StoppedBy::Cancel,
                ..
            }
        ),
        "{state:?}"
    );
    let executed = RunEvidence::Executed {
        progress: tracker.changes(&progress(&[
            ("web", "alpha", cancelled),
            (
                "web",
                "alpha",
                json!({"type": "failed", "error": create_error()}),
            ),
        ])),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [],
            "failed": {"type": "operation", "operation": operation("web"), "error": {"type": "cancelled"}},
            "unexecuted": [operation("web")]
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, executed).unwrap();
    let state = &web_row(&store, &who).state;
    assert!(
        matches!(
            state,
            RowState::Failed {
                stopped_by: StoppedBy::Nothing,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Unchanged),
            ("web".to_owned(), NodeStatus::Failed)
        ]
    );
    assert!(cancelled_nodes(&store, &who, 1).is_empty());
}

#[test]
fn a_service_the_cancel_stopped_reads_cancelled_at_its_node_beside_a_real_failure() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Prepared(preview(&["web", "web", "api"])),
        )
        .unwrap();
    cancel(&store, &who, 1).unwrap();
    let executed = RunEvidence::Executed {
        progress: RowTracker::default().changes(&progress(&[
            ("web", "alpha", json!({"type": "completed"})),
            (
                "web",
                "alpha",
                json!({"type": "failed", "error": {"type": "cancelled"}}),
            ),
            (
                "api",
                "alpha",
                json!({"type": "failed", "error": create_error()}),
            ),
        ])),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [operation("web")],
            "failed": {"type": "operation", "operation": operation("api"), "error": create_error()},
            "unexecuted": [operation("web")]
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, executed).unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Cancelled);
    let state = &web_row(&store, &who).state;
    assert!(
        matches!(
            state,
            RowState::Failed {
                stopped_by: StoppedBy::Cancel,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Failed),
            ("web".to_owned(), NodeStatus::Failed)
        ]
    );
    assert_eq!(
        cancelled_nodes(&store, &who, 1),
        ["web"],
        "the cancel, not api's failure, stopped web, so its node reads as its row does"
    );
    assert!(
        !outcome_cancelled(&store, &who, 1),
        "the reason names api's real failure"
    );
}

/// A cancel stops web while api's create, running beside it, fails on its own. The
/// runner names only the first failure it saw, web's cancel, and reports api's
/// operation as unexecuted; api's row holds its real failure.
#[test]
fn a_real_failure_beside_the_cancelled_work_the_outcome_names_wins_the_reason_and_its_node() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    cancel(&store, &who, 1).unwrap();
    let executed = RunEvidence::Executed {
        progress: RowTracker::default().changes(&progress(&[
            (
                "web",
                "alpha",
                json!({"type": "failed", "error": {"type": "cancelled"}}),
            ),
            (
                "api",
                "alpha",
                json!({"type": "failed", "error": create_error()}),
            ),
        ])),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [],
            "failed": {"type": "operation", "operation": operation("web"), "error": {"type": "cancelled"}},
            "unexecuted": [operation("api")]
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, executed).unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Cancelled);
    assert!(
        matches!(
            web_row(&store, &who).state,
            RowState::Failed {
                stopped_by: StoppedBy::Cancel,
                ..
            }
        ),
        "the cancel stopped web's row"
    );
    assert!(
        !outcome_cancelled(&store, &who, 1),
        "api failed on its own, so the reason is no repeat of the cancel"
    );
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Failed),
            ("web".to_owned(), NodeStatus::Failed)
        ]
    );
    assert_eq!(cancelled_nodes(&store, &who, 1), ["web"]);

    // The dashboard reads this snapshot (store-deployments.test.ts).
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    let snapshot = json!({
        "outcome": view.deployment.outcome,
        "nodes": view.nodes.iter().map(|node| json!({
            "name": node.node.name(), "outcome": node.outcome, "cancelled": node.cancelled
        })).collect::<Vec<_>>(),
    });
    assert_eq!(
        snapshot["outcome"]["reason"], "api: create Container failed",
        "{snapshot:#}"
    );
    let mut text = serde_json::to_string_pretty(&snapshot).unwrap();
    text.push('\n');
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/cancel_beside_a_real_failure.json");
    if std::env::var_os("PLOYZ_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(&path).unwrap_or_default(),
        text,
        "rerun with PLOYZ_BLESS=1 and review {}",
        path.display()
    );
}

/// A cancel stops web, then api fails on its own, then web's next operation fails on
/// its own on the same row. The Store keeps web's row finished from the cancel, but
/// api failed on its own first, so api names the reason.
#[test]
fn the_first_real_failure_names_the_reason_though_a_cancel_finished_another_row_first() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(
            &id(1),
            &a,
            RunEvidence::Prepared(preview(&["web", "api", "web"])),
        )
        .unwrap();
    cancel(&store, &who, 1).unwrap();
    let cancelled = json!({"type": "failed", "error": {"type": "cancelled"}});
    let failed = json!({"type": "failed", "error": create_error()});
    let mut tracker = RowTracker::default();
    let mut report = |rows: &[(&str, &str, Value)]| tracker.changes(&progress(rows));
    // real-wait: the Store stamps rows with the wall clock in whole seconds.
    let next_second = || std::thread::sleep(std::time::Duration::from_secs(1));
    let web_stopped = report(&[
        ("web", "alpha", cancelled.clone()),
        ("api", "alpha", waiting(5_000)),
    ]);
    store
        .record(&id(1), &a, RunEvidence::Progress(web_stopped))
        .unwrap();
    next_second();
    let api_failed = report(&[
        ("web", "alpha", cancelled.clone()),
        ("api", "alpha", failed.clone()),
    ]);
    store
        .record(&id(1), &a, RunEvidence::Progress(api_failed))
        .unwrap();
    next_second();
    let executed = RunEvidence::Executed {
        progress: report(&[
            ("web", "alpha", cancelled),
            ("api", "alpha", failed.clone()),
            ("web", "alpha", failed),
        ]),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [],
            "failed": {"type": "operation", "operation": operation("web"), "error": {"type": "cancelled"}},
            "unexecuted": [operation("api"), operation("web")]
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, executed).unwrap();
    let web = web_row(&store, &who);
    assert!(
        matches!(
            web.state,
            RowState::Failed {
                stopped_by: StoppedBy::Nothing,
                ..
            }
        ),
        "{:?}",
        web.state
    );
    let api = &rows(&store, &who, 1)
        .into_iter()
        .find(|(node, _)| node == "api")
        .unwrap()
        .1[0];
    assert!(
        web.finished_at < api.finished_at,
        "the cancel finished web's row before api failed: {web:?} {api:?}"
    );
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    let Some(ployz_store::Outcome::Executed {
        reason, cancelled, ..
    }) = view.deployment.outcome
    else {
        panic!("expected an executed outcome");
    };
    assert_eq!(
        reason.as_deref(),
        Some("api: create Container failed"),
        "api failed on its own before web did"
    );
    assert!(!cancelled);
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Failed),
            ("web".to_owned(), NodeStatus::Failed)
        ]
    );
    assert!(
        cancelled_nodes(&store, &who, 1).is_empty(),
        "web failed on its own, so its node reads Failed, not Cancelled"
    );
}

/// The row state and Node Outcome a Store from before Cancelled decodes, as it
/// shipped them.
mod before_cancelled {
    use std::collections::BTreeMap;

    use ployz_store::{FailedAt, RowPhase};
    use serde::Deserialize;
    use serde_json::Value;

    #[derive(Debug, Deserialize)]
    #[serde(tag = "state", rename_all = "snake_case")]
    pub enum RowState {
        Pending,
        Running {
            #[expect(dead_code, reason = "decoded as it shipped")]
            phase: RowPhase,
            #[serde(default)]
            #[expect(dead_code, reason = "decoded as it shipped")]
            serving: bool,
        },
        Completed,
        Failed {
            reason: String,
            #[expect(dead_code, reason = "decoded as it shipped")]
            cause: Vec<String>,
            #[serde(default)]
            #[expect(dead_code, reason = "decoded as it shipped")]
            step: Option<FailedAt>,
            #[serde(default)]
            #[expect(dead_code, reason = "decoded as it shipped")]
            log: Option<Value>,
            #[serde(default)]
            #[expect(dead_code, reason = "decoded as it shipped")]
            unanswered: bool,
            #[serde(default)]
            #[expect(dead_code, reason = "decoded as it shipped")]
            out_of_memory: Option<Value>,
        },
        NotAttempted,
        Unknown,
    }

    #[derive(Debug, Deserialize)]
    pub struct RowTransition {
        #[expect(dead_code, reason = "decoded as it shipped")]
        pub at: i64,
        #[serde(flatten)]
        pub state: RowState,
    }

    #[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
    #[serde(rename_all = "snake_case")]
    pub enum NodeStatus {
        Pending,
        Deployed,
        Removed,
        Failed,
        NotAttempted,
        Unchanged,
        Unknown,
    }

    /// The run document, as far as its Node Outcomes.
    #[derive(Debug, Deserialize)]
    pub struct Run {
        #[serde(default)]
        pub nodes: BTreeMap<String, NodeStatus>,
    }
}

#[test]
fn a_store_from_before_cancelled_reads_the_work_a_cancel_stopped_as_failed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store.db");
    let (store, who) =
        shop_in(ConfigStore::open(&format!("sqlite:{}", path.display()), backend::key()).unwrap());
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    cancel(&store, &who, 1).unwrap();
    let cancelled = json!({"type": "failed", "error": {"type": "cancelled"}});
    let mut tracker = RowTracker::default();
    let stopped = tracker.changes(&progress(&[
        ("web", "alpha", json!({"type": "completed"})),
        ("api", "alpha", cancelled),
    ]));
    let executed = RunEvidence::Executed {
        progress: stopped,
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [operation("web")],
            "failed": {"type": "operation", "operation": operation("api"), "error": {"type": "cancelled"}},
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, executed).unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Cancelled);
    assert_eq!(cancelled_nodes(&store, &who, 1), ["api"]);
    let api = rows(&store, &who, 1)
        .into_iter()
        .find(|(node, _)| node == "api")
        .unwrap();
    assert!(
        matches!(
            api.1[0].state,
            RowState::Failed {
                stopped_by: StoppedBy::Cancel,
                ..
            }
        ),
        "{:?}",
        api.1[0].state
    );

    // A Store rolled back past Cancelled still reads this Deployment, as Failed.
    let sql = rusqlite::Connection::open(&path).unwrap();
    let run: String = sql
        .query_row("SELECT run FROM config_deployment", [], |row| row.get(0))
        .unwrap();
    let run: before_cancelled::Run = serde_json::from_str(&run).unwrap();
    let mut outcomes: Vec<_> = run.nodes.into_values().collect();
    outcomes.sort();
    assert_eq!(
        outcomes,
        [
            before_cancelled::NodeStatus::Deployed,
            before_cancelled::NodeStatus::Failed
        ]
    );
    let (state, history): (String, String) = sql
        .query_row(
            "SELECT state, history FROM config_deployment_row WHERE service = 'api'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let state: before_cancelled::RowState = serde_json::from_str(&state).unwrap();
    assert!(
        matches!(&state, before_cancelled::RowState::Failed { reason, .. } if reason == "Cancelled"),
        "{state:?}"
    );
    let history: Vec<before_cancelled::RowTransition> = serde_json::from_str(&history).unwrap();
    assert!(
        matches!(
            history.last().map(|entry| &entry.state),
            Some(before_cancelled::RowState::Failed { .. })
        ),
        "{history:?}"
    );
}

#[test]
fn a_runner_that_loses_track_after_preparing_leaves_the_outcome_unknown() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    // Its step is retried: it may have executed, so nothing replays.
    let retried = store.claim(&id(1), &a).unwrap_err();
    assert_eq!(retried.code, RpcErrorCode::Conflict);
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Unknown);
    assert!(
        nodes(&store, &who, 1)
            .iter()
            .all(|(_, outcome)| *outcome == NodeStatus::Unknown)
    );
    assert_eq!(
        code(store.record(&id(1), &a, succeeded(&["web", "api"]))),
        RpcErrorCode::Conflict
    );
    assert_eq!(changed(&store, &who), ["api", "web"]);

    // Abandoned after preparing: unknown too.
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store.record(&id(2), &a, RunEvidence::Abandoned).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Unknown);
    store.record(&id(2), &a, RunEvidence::Abandoned).unwrap();
}

#[test]
fn a_runner_that_stops_before_preparing_executed_nothing() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    // Only its owner may abandon it, once it claimed it.
    assert_eq!(
        code(store.record(&id(1), &a, RunEvidence::Abandoned)),
        RpcErrorCode::Conflict
    );
    store.claim(&id(1), &a).unwrap();
    store.record(&id(1), &a, RunEvidence::Abandoned).unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
    assert!(matches!(
        view.deployment.outcome,
        Some(ployz_store::Outcome::NotExecuted { .. })
    ));

    // Abandoning after an outcome changes nothing.
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(2), &a, succeeded(&["web", "api"]))
        .unwrap();
    store.record(&id(2), &a, RunEvidence::Abandoned).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Applied);
    // An ended Deployment can't be cancelled.
    assert_eq!(code(cancel(&store, &who, 2)), RpcErrorCode::Conflict);
}

fn retry(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    source: u8,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Retry(Retry {
            id: id(n),
            deployment: id(source),
            rolls_back: None,
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        &ployz_store::Trusted::default(),
    )
}

fn start(store: &ConfigStore, who: &Actor, n: u8) -> Result<DeploymentSummary, RpcError> {
    store.write(who, &Start { deployment: id(n) })
}

/// Deployment `n` claimed by `runner-a`, which fails `api` after applying `web`.
fn fail_api(store: &ConfigStore, n: u8) -> ployz_core::DeployIntent {
    let a = runner("runner-a");
    let intent = store.claim(&id(n), &a).unwrap().intent;
    store
        .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let failed = RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [operation("web")],
            "failed": {"type": "operation", "operation": operation("api"), "error": {"type": "cancelled"}},
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(n), &a, failed).unwrap();
    intent
}

#[test]
fn a_retry_ships_exactly_what_the_failed_deployment_froze() {
    let (store, who) = shop();
    let first = admit(&store, &who, 1, &[], None).unwrap();
    let frozen = fail_api(&store, 1);
    // A newer Saved revision, admitted and cancelled before it ran.
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    cancel(&store, &who, 2).unwrap();

    let retried = retry(&store, &who, 3, 1).unwrap();
    assert_eq!(
        (
            retried.number,
            retried.status,
            retried.saved,
            retried.services
        ),
        (
            Some(3),
            DeploymentStatus::Queued,
            first.saved,
            first.services
        )
    );
    // Replaying it is idempotent; its ID with another source is not.
    assert_eq!(retry(&store, &who, 3, 1).unwrap().number, Some(3));
    assert_eq!(code(retry(&store, &who, 3, 2)), RpcErrorCode::Conflict);
    // The failed one keeps its Node Outcomes; the retry targets every node again.
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Failed),
            ("web".to_owned(), NodeStatus::Deployed)
        ]
    );
    assert!(
        nodes(&store, &who, 3)
            .iter()
            .all(|(_, outcome)| *outcome == NodeStatus::Pending)
    );
    let claimed = store.claim(&id(3), &runner("runner-b")).unwrap();
    assert_eq!(claimed.intent, frozen);
    assert_eq!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(3) })
            .unwrap()
            .namespace
            .as_str(),
        "shop-production"
    );
    // A cancelled Deployment can be retried too, with its own Saved revision, once
    // the newer #3 ends.
    let b = runner("runner-b");
    store
        .record(&id(3), &b, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(3), &b, succeeded(&["web", "api"]))
        .unwrap();
    let newer = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap()
        .deployment
        .saved;
    assert_ne!(newer, first.saved);
    assert_eq!(retry(&store, &who, 4, 2).unwrap().saved, newer);
}

/// Deployment `n` claimed by `runner-a` and applied; the Deploy Intent it ran.
fn apply(store: &ConfigStore, n: u8) -> ployz_core::DeployIntent {
    let a = runner("runner-a");
    let intent = store.claim(&id(n), &a).unwrap().intent;
    store
        .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(n), &a, succeeded(&["web", "api"]))
        .unwrap();
    intent
}

fn rolls_back(store: &ConfigStore, who: &Actor, n: u8) -> Vec<u64> {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .rolls_back
}

#[test]
fn redeploying_an_older_deployment_rolls_back_to_what_it_froze() {
    let (store, who) = shop();
    let first = admit(&store, &who, 1, &[], None).unwrap();
    let frozen = apply(&store, 1);
    set_replicas(&store, &who, "web", 3);
    let second = admit(&store, &who, 2, &[], None).unwrap();
    apply(&store, 2);
    assert_ne!(second.saved, first.saved);
    assert_eq!(rolls_back(&store, &who, 1), [2]);
    assert!(rolls_back(&store, &who, 2).is_empty());

    // #1 applied and #2 applied after it: redeploying #1 ships #1's revision again.
    let rolled_back = retry(&store, &who, 3, 1).unwrap();
    assert_eq!(
        (rolled_back.number, rolled_back.status, rolled_back.saved),
        (Some(3), DeploymentStatus::Queued, first.saved)
    );
    assert_eq!(apply(&store, 3), frozen);
    assert_eq!(rolls_back(&store, &who, 1), [2, 3]);
    // What #2 saved is still the latest Saved revision, so it shows as a change to
    // deploy, and the next Deploy moves forward to it.
    assert_eq!(changed(&store, &who), ["web"]);
    assert_eq!(
        admit(&store, &who, 4, &[], None).unwrap().saved,
        second.saved
    );

    // The newest applied Deployment redeploys too, rolling nothing back.
    apply(&store, 4);
    assert!(rolls_back(&store, &who, 4).is_empty());
    assert_eq!(retry(&store, &who, 5, 4).unwrap().saved, second.saved);
}

#[test]
fn a_redeploy_is_refused_unless_its_deployment_ended() {
    let (store, who) = shop();
    let other = Actor::system(OrganizationId::parse("other").unwrap());
    admit(&store, &who, 1, &[], None).unwrap();
    assert_eq!(code(retry(&store, &other, 9, 1)), RpcErrorCode::NotFound);
    assert_eq!(code(retry(&store, &who, 9, 8)), RpcErrorCode::NotFound);
    // Queued, running or cancelling: not ended yet.
    assert_eq!(code(retry(&store, &who, 9, 1)), RpcErrorCode::Conflict);
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    assert_eq!(code(retry(&store, &who, 9, 1)), RpcErrorCode::Conflict);
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    cancel(&store, &who, 1).unwrap();
    assert_eq!(code(retry(&store, &who, 9, 1)), RpcErrorCode::Conflict);
    // Its runner finished before it saw the cancel: it applied, and redeploys.
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Applied);
    // A superseded one never ran: deploy again instead.
    admit(&store, &who, 2, &[], None).unwrap();
    admit(&store, &who, 3, &[], None).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Superseded);
    assert_eq!(code(retry(&store, &who, 9, 2)), RpcErrorCode::Conflict);
    // A refused redeploy queued nothing, and an accepted one supersedes what's queued.
    fail_api(&store, 3);
    assert_eq!(retry(&store, &who, 9, 3).unwrap().number, Some(4));
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Failed);
    admit(&store, &who, 5, &[], None).unwrap();
    retry(&store, &who, 6, 3).unwrap();
    assert_eq!(status(&store, &who, 5), DeploymentStatus::Superseded);
    assert_eq!(status(&store, &who, 9), DeploymentStatus::Superseded);
    assert_eq!(retry(&store, &who, 7, 1).unwrap().number, Some(7));
    assert_eq!(status(&store, &who, 6), DeploymentStatus::Superseded);
}

/// Redeploy `source` as `n`, confirming that it rolls back `confirmed`.
fn rollback(
    store: &ConfigStore,
    who: &Actor,
    (n, source): (u8, u8),
    confirmed: &[u64],
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Retry(Retry {
            id: id(n),
            deployment: id(source),
            rolls_back: Some(confirmed.to_vec()),
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        &ployz_store::Trusted::default(),
    )
}

#[test]
fn a_redeploy_rolls_back_every_newer_deployment_that_may_have_changed_the_servers() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    // #2 lost track after preparing: it may have changed the Servers.
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store.record(&id(2), &a, RunEvidence::Abandoned).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Unknown);
    // #3 was cancelled before it started, #4 superseded and #5 still queued: none ran.
    admit(&store, &who, 3, &[], None).unwrap();
    cancel(&store, &who, 3).unwrap();
    admit(&store, &who, 4, &[], None).unwrap();
    admit(&store, &who, 5, &[], None).unwrap();
    assert_eq!(rolls_back(&store, &who, 1), [2]);

    // What the caller confirmed must still be what it rolls back.
    let stale = rollback(&store, &who, (6, 1), &[]).unwrap_err();
    assert_eq!(stale.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(stale.details["rolls_back"], json!([2]));
    assert_eq!(status(&store, &who, 5), DeploymentStatus::Queued);
    assert_eq!(
        rollback(&store, &who, (6, 1), &[2]).unwrap().number,
        Some(6)
    );
}

#[test]
fn redeploying_an_older_deployment_waits_for_a_newer_one_in_flight() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-a")).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Running);

    // Applied State may yet change under #2, so nothing older redeploys meanwhile.
    let waiting = retry(&store, &who, 3, 1).unwrap_err();
    assert_eq!(waiting.code, RpcErrorCode::Conflict);
    assert_eq!(waiting.message, "Wait for #2 to finish, then redeploy.");
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Running);
}

#[test]
fn a_newer_deployment_whose_runner_is_gone_does_not_hold_up_a_redeploy() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-a")).unwrap();
    backend::execute(&url, "UPDATE config_deployment SET lease = 0");
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Unknown);

    assert_eq!(retry(&store, &who, 3, 1).unwrap().number, Some(3));
}

/// A store of its own for one case, so no other case's claim takes its row over.
fn own_shop() -> (ConfigStore, Actor, String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    (store, who, url, dir)
}

/// Lapse Deployment `n`'s runner lease, as an hour passing after its claim would:
/// it reads `started_at + 600`.
fn lapse(url: &str, n: u8) {
    backend::execute(
        url,
        &format!(
            "UPDATE config_deployment SET started = started - 3600, lease = started - 3000 \
             WHERE id = '{}'",
            id(n)
        ),
    );
}

/// How Deployment `n` reads: its status, what its `ended_at` says against
/// `expected`, and whether its `ended` column is set.
fn ending(
    (store, who, url): (&ConfigStore, &Actor, &str),
    n: u8,
    expected: Ended,
) -> (DeploymentStatus, String, i64) {
    let deployment = store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .deployment;
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let (started, ended) = (deployment.started_at, deployment.ended_at);
    let holds = match expected {
        Ended::Set => ended.is_some_and(|ended| deployment.admitted_at <= ended && ended <= now),
        Ended::Started => started.zip(ended).is_some_and(|(s, e)| s <= e && e <= now),
        Ended::AtLease => ended.is_some() && ended == started.map(|started| started + 600),
    };
    let verdict = if holds {
        format!("{expected:?}")
    } else {
        format!("ended_at {ended:?}, started_at {started:?}, now {now}")
    };
    let column = backend::count(
        url,
        &format!(
            "SELECT COUNT(*) FROM config_deployment WHERE id = '{}' AND ended IS NOT NULL",
            id(n)
        ),
    );
    (deployment.status, verdict, column)
}

/// What a Deployment's `ended_at` must say.
#[derive(Clone, Copy, Debug)]
enum Ended {
    /// Set, no earlier than its admission and no later than now.
    Set,
    /// Set, no earlier than its start and no later than now.
    Started,
    /// Its runner lease: `started_at + 600` after [`lapse`].
    AtLease,
}

#[test]
fn every_deployment_that_leaves_flight_records_when_it_ended() {
    use DeploymentStatus::{Applied, Cancelled, Failed, Superseded, Unknown};
    let (a, b) = (runner("runner-a"), runner("runner-b"));
    let mut read = Vec::new();
    let mut expected = Vec::new();
    let mut case = |name: &'static str,
                    status: DeploymentStatus,
                    ended: Ended,
                    column: i64,
                    drive: &dyn Fn(&ConfigStore, &Actor, &str)| {
        let (store, who, url, _dir) = own_shop();
        drive(&store, &who, &url);
        let (status_read, verdict, column_read) = ending((&store, &who, &url), 1, ended);
        read.push((name, status_read, verdict, column_read));
        expected.push((name, status, format!("{ended:?}"), column));
    };

    case(
        "superseded from the queue",
        Superseded,
        Ended::Set,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            admit(store, who, 2, &[], None).unwrap();
        },
    );
    case(
        "taken over live",
        Unknown,
        Ended::Started,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            admit(store, who, 2, &[], None).unwrap();
            store.claim(&id(2), &b).unwrap();
        },
    );
    case(
        "taken over lapsed",
        Unknown,
        Ended::AtLease,
        1,
        &|store, who, url| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            lapse(url, 1);
            admit(store, who, 2, &[], None).unwrap();
            store.claim(&id(2), &b).unwrap();
        },
    );
    case(
        "claimed again after preparing",
        Unknown,
        Ended::Started,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            store
                .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
                .unwrap();
            assert_eq!(code(store.claim(&id(1), &a)), RpcErrorCode::Conflict);
        },
    );
    case(
        "abandoned after preparing",
        Unknown,
        Ended::Started,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            store
                .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
                .unwrap();
            store.record(&id(1), &a, RunEvidence::Abandoned).unwrap();
        },
    );
    case(
        "alive after its lease lapsed",
        Unknown,
        Ended::AtLease,
        1,
        &|store, who, url| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            lapse(url, 1);
            store.record(&id(1), &a, RunEvidence::Alive).unwrap();
        },
    );
    case(
        "lapsed, nothing written",
        Unknown,
        Ended::AtLease,
        0,
        &|store, who, url| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            lapse(url, 1);
        },
    );
    // Exits that record their end on main already.
    case(
        "cancelled while queued",
        Cancelled,
        Ended::Set,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            cancel(store, who, 1).unwrap();
        },
    );
    case("applied", Applied, Ended::Started, 1, &|store, who, _| {
        admit(store, who, 1, &[], None).unwrap();
        apply(store, 1);
    });
    case(
        "not executed",
        Failed,
        Ended::Started,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            store
                .record(&id(1), &a, RunEvidence::NotExecuted("stopped".into()))
                .unwrap();
        },
    );
    case(
        "abandoned before preparing",
        Failed,
        Ended::Started,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            store.record(&id(1), &a, RunEvidence::Abandoned).unwrap();
        },
    );
    case(
        "cancelled while running",
        Cancelled,
        Ended::Started,
        1,
        &|store, who, _| {
            admit(store, who, 1, &[], None).unwrap();
            store.claim(&id(1), &a).unwrap();
            cancel(store, who, 1).unwrap();
            store
                .record(&id(1), &a, RunEvidence::NotExecuted("stopped".into()))
                .unwrap();
        },
    );

    assert_eq!(read, expected);
}

fn summary(store: &ConfigStore, who: &Actor, n: u8) -> DeploymentSummary {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .deployment
}

/// Move Deployment `n`'s recorded end `seconds` earlier.
fn ended_earlier(url: &str, n: u8, seconds: i64) {
    backend::execute(
        url,
        &format!(
            "UPDATE config_deployment SET ended = ended - {seconds} WHERE id = '{}'",
            id(n)
        ),
    );
}

/// A row in a shape no Store writes, which a write in SQL can leave, reads as its
/// columns say: one applied or failed with no end, one queued with a start and no
/// runner, one running with no runner, and Cloud's fixtures' applied one with a
/// start and no runner or end, and with neither. A cancel still moves the second
/// pair.
#[test]
fn a_deployment_row_no_store_writes_reads_as_its_columns_say() {
    let (store, who, url, _dir) = own_shop();
    let set = |n: u8, columns: &str| {
        backend::execute(
            &url,
            &format!(
                "UPDATE config_deployment SET {columns} WHERE id = '{}'",
                id(n)
            ),
        );
    };
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    set(1, "ended = NULL");
    admit(&store, &who, 2, &[], None).unwrap();
    set(2, "status = 'failed'");
    admit(&store, &who, 3, &[], None).unwrap();
    set(3, "started = 1");
    let read = |n: u8| {
        let shown = summary(&store, &who, n);
        (
            shown.status,
            shown.runner.is_some(),
            shown.started_at,
            shown.ended_at.is_some(),
        )
    };
    let mut seen = vec![read(1), read(2), read(3)];
    cancel(&store, &who, 3).unwrap();
    seen.push(read(3));
    admit(&store, &who, 4, &[], None).unwrap();
    store.claim(&id(4), &runner("runner-a")).unwrap();
    set(4, "runner = NULL");
    let started = summary(&store, &who, 4).started_at;
    seen.push(read(4));
    cancel(&store, &who, 4).unwrap();
    seen.push(read(4));
    admit(&store, &who, 5, &[], None).unwrap();
    set(5, "status = 'applied', started = 1");
    seen.push(read(5));
    admit(&store, &who, 6, &[], None).unwrap();
    set(6, "status = 'applied'");
    seen.push(read(6));
    use DeploymentStatus as S;
    assert_eq!(
        seen,
        [
            (S::Applied, true, summary(&store, &who, 1).started_at, false),
            (S::Failed, false, None, false),
            (S::Queued, false, Some(1), false),
            (S::Cancelled, false, Some(1), true),
            (S::Running, false, started, false),
            (S::Cancelling, false, started, false),
            (S::Applied, false, Some(1), false),
            (S::Applied, false, None, false),
        ]
    );
}

/// A claimed row in a shape no Store writes moves through each edge as its
/// columns say: its runner's records renew its runner lease and end it, a newer
/// claim takes it over, its Interrupted record after that ends it then, a claim
/// takes a queued one, and a lapsed one reads Unknown.
#[test]
fn a_deployment_row_no_store_writes_moves_through_each_edge() {
    let (store, who, url, _dir) = own_shop();
    let (a, b) = (runner("runner-a"), runner("runner-b"));
    let set = |n: u8, columns: &str| {
        backend::execute(
            &url,
            &format!(
                "UPDATE config_deployment SET {columns} WHERE id = '{}'",
                id(n)
            ),
        );
    };
    let read = |n: u8| {
        let shown = summary(&store, &who, n);
        (shown.status, shown.started_at, shown.ended_at)
    };
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    set(1, "started = NULL, lease = lease - 590");
    store.record(&id(1), &a, RunEvidence::Alive).unwrap();
    set(1, "lease = lease - 300");
    let renewed = read(1);
    store
        .record(&id(1), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    let failed = read(1);
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    set(2, "started = NULL");
    admit(&store, &who, 3, &[], None).unwrap();
    set(3, "started = 1");
    store.claim(&id(3), &b).unwrap();
    let taken_over = read(2);
    let claimed = read(3);
    set(2, "ended = ended - 100");
    let before = read(2).2;
    let interrupted = RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "interrupted",
            "completed": [operation("web"), operation("api")],
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(2), &a, interrupted).unwrap();
    let restamped = read(2).2;
    set(3, "started = NULL, lease = 0");
    let lapsed = read(3);
    use DeploymentStatus as S;
    assert_eq!(
        [
            (renewed.0, renewed.1, renewed.2.is_some()),
            (failed.0, failed.1, failed.2.is_some()),
            (taken_over.0, taken_over.1, taken_over.2.is_some()),
            (
                claimed.0,
                claimed.1.filter(|&started| started > 1),
                claimed.2.is_some()
            ),
            (lapsed.0, lapsed.1, lapsed.2.is_some()),
        ],
        [
            (S::Running, None, false),
            (S::Failed, None, true),
            (S::Unknown, None, true),
            (S::Running, claimed.1, false),
            (S::Unknown, None, false),
        ]
    );
    assert!(restamped > before, "{before:?} then {restamped:?}");
}

/// A taken-over run that records it was interrupted ended when its runner says
/// it stopped, after the takeover.
#[test]
fn an_interrupted_record_after_a_takeover_ends_the_run_then() {
    let (store, who, url, _dir) = own_shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-b")).unwrap();
    ended_earlier(&url, 1, 100);
    let taken_over = summary(&store, &who, 1).ended_at.unwrap();
    let interrupted = RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "interrupted",
            "completed": [operation("web"), operation("api")],
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, interrupted).unwrap();
    let recorded = summary(&store, &who, 1);
    assert_eq!(recorded.status, DeploymentStatus::Unknown);
    assert!(
        recorded.ended_at.is_some_and(|ended| ended > taken_over),
        "{recorded:?}, taken over at {taken_over}"
    );
}

/// Each record from its runner renews the runner lease, so a run that keeps
/// recording outlasts the runner lease it claimed with.
#[test]
fn a_record_from_its_runner_renews_the_runner_lease() {
    let (store, who, url, _dir) = own_shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    let shift = |seconds: i64| {
        backend::execute(
            &url,
            &format!(
                "UPDATE config_deployment SET lease = lease - {seconds} WHERE id = '{}'",
                id(1)
            ),
        );
    };
    // Ten seconds left on the runner lease it claimed with.
    shift(590);
    store.record(&id(1), &a, RunEvidence::Alive).unwrap();
    // Five minutes on, the renewed runner lease still holds.
    shift(300);
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Running);
}

/// A claimed Deployment whose runner lease still holds hasn't ended, running or
/// cancelling, however little of its runner lease is left.
#[test]
fn a_claim_whose_runner_lease_holds_has_not_ended() {
    let (store, who, url, _dir) = own_shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    // Ten seconds left on the runner lease it claimed with.
    backend::execute(
        &url,
        &format!(
            "UPDATE config_deployment SET lease = lease - 590 WHERE id = '{}'",
            id(1)
        ),
    );
    let running = summary(&store, &who, 1);
    cancel(&store, &who, 1).unwrap();
    let cancelling = summary(&store, &who, 1);
    assert_eq!(
        [
            (running.status, running.ended_at),
            (cancelling.status, cancelling.ended_at),
        ],
        [
            (DeploymentStatus::Running, None),
            (DeploymentStatus::Cancelling, None),
        ]
    );
}

/// A heartbeat from a runner that was taken over changes nothing about when its
/// run ended.
#[test]
fn a_heartbeat_after_a_takeover_keeps_when_the_run_ended() {
    let (store, who, url, _dir) = own_shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &runner("runner-b")).unwrap();
    ended_earlier(&url, 1, 100);
    let taken_over = summary(&store, &who, 1).ended_at;
    store.record(&id(1), &a, RunEvidence::Alive).unwrap();
    let after = summary(&store, &who, 1);
    assert_eq!(
        (after.status, after.ended_at),
        (DeploymentStatus::Unknown, taken_over)
    );
}

#[test]
fn a_full_rollback_retires_the_services_added_since() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
            },
        )
        .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    // #2 adds `cron`.
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("cron").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    apply(&store, 2);
    assert!(changed(&store, &who).is_empty());

    // Rolling back to #1 takes `cron` off, and its saved settings show as staged.
    retry(&store, &who, 3, 1).unwrap();
    assert!(
        nodes(&store, &who, 3)
            .iter()
            .any(|(name, _)| name == "cron")
    );
    apply(&store, 3);
    assert_eq!(changed(&store, &who), ["cron"]);
}

#[test]
fn only_a_queued_deployment_starts() {
    let (store, who) = shop();
    let other = Actor::system(OrganizationId::parse("other").unwrap());
    admit(&store, &who, 1, &[], None).unwrap();
    assert_eq!(code(start(&store, &other, 1)), RpcErrorCode::NotFound);
    // Starting changes nothing: a runner still claims it.
    assert_eq!(
        start(&store, &who, 1).unwrap().status,
        DeploymentStatus::Queued
    );
    assert_eq!(
        start(&store, &who, 1).unwrap().status,
        DeploymentStatus::Queued
    );
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    assert_eq!(code(start(&store, &who, 1)), RpcErrorCode::Conflict);
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(code(start(&store, &who, 1)), RpcErrorCode::Conflict);
    admit(&store, &who, 2, &[], None).unwrap();
    admit(&store, &who, 3, &[], None).unwrap();
    assert_eq!(code(start(&store, &who, 2)), RpcErrorCode::Conflict);
    cancel(&store, &who, 3).unwrap();
    assert_eq!(code(start(&store, &who, 3)), RpcErrorCode::Conflict);
}

#[test]
fn a_targeted_deploy_and_its_plan_cover_only_the_named_services() {
    let (store, who) = shop();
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
    assert_eq!(plan.version, diff(&store, &who).version);
    assert_eq!(
        plan.changes
            .iter()
            .map(|change| change.name.as_str())
            .collect::<Vec<_>>(),
        ["web"]
    );
    assert_eq!(
        serde_json::to_value(&plan.unresolved).unwrap(),
        json!(["operations"])
    );
    assert_eq!(plan.namespace.as_str(), "shop-production");
    assert_eq!(
        code(admit(&store, &who, 1, &["nope"], None)),
        RpcErrorCode::NotFound
    );

    admit(&store, &who, 1, &["web"], None).unwrap();
    let claimed = store.claim(&id(1), &runner("runner-a")).unwrap();
    assert_eq!(
        claimed
            .intent
            .options
            .selected
            .iter()
            .map(|attempt| attempt.name.as_str())
            .collect::<Vec<_>>(),
        ["web"]
    );
    assert_eq!(changed(&store, &who), ["api"]);
}

#[test]
fn deployments_page_newest_first_within_the_organization() {
    let (store, who) = shop();
    for n in 1..=3 {
        admit(&store, &who, n, &[], None).unwrap();
    }
    let page = |cursor: Option<String>| {
        store
            .read(
                &who,
                &DeploymentsQuery {
                    limit: Some(2),
                    cursor,
                    ..DeploymentsQuery::default()
                },
            )
            .unwrap()
    };
    let first = page(None);
    assert_eq!(
        first
            .deployments
            .iter()
            .map(|d| d.number)
            .collect::<Vec<_>>(),
        [Some(3), Some(2)]
    );
    let last = page(first.next_cursor);
    assert_eq!(
        last.deployments
            .iter()
            .map(|d| d.number)
            .collect::<Vec<_>>(),
        [Some(1)]
    );
    assert_eq!(last.next_cursor, None);
    let bad_limit = store.read(
        &who,
        &DeploymentsQuery {
            limit: Some(0),
            ..DeploymentsQuery::default()
        },
    );
    assert_eq!(code(bad_limit), RpcErrorCode::InvalidArgument);
    let stranger = Actor::system(OrganizationId::parse("other").unwrap());
    assert_eq!(
        code(store.read(&stranger, &ployz_store::DeploymentQuery { id: id(1) })),
        RpcErrorCode::NotFound
    );
}

#[test]
fn a_services_deployments_fill_each_page_past_those_that_skip_it() {
    let (store, who) = shop();
    for (n, services) in [(1, ["web"]), (2, ["api"]), (3, ["api"]), (4, ["web"])] {
        admit(&store, &who, n, &services, None).unwrap();
    }
    let page = |cursor: Option<String>| {
        store
            .read(
                &who,
                &DeploymentsQuery {
                    limit: Some(1),
                    cursor,
                    service: Some(ServiceName::parse("web").unwrap()),
                    ..DeploymentsQuery::default()
                },
            )
            .unwrap()
    };
    let numbers = |page: &ployz_store::DeploymentsView| {
        page.deployments
            .iter()
            .map(|d| d.number)
            .collect::<Vec<_>>()
    };
    let first = page(None);
    assert_eq!(numbers(&first), [Some(4)]);
    let second = page(first.next_cursor);
    assert_eq!(numbers(&second), [Some(1)]);
    assert_eq!(second.next_cursor, None);
}

#[test]
fn a_staged_removal_leaves_applied_state_until_its_deploy_confirms_it() {
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();

    let remove = RemoveService {
        environment: EnvironmentRef::default(),
        service: ServiceName::parse("web").unwrap(),
    };
    store.write(&who, &remove).unwrap();
    // Nothing ran: `web` is still applied, and lists as removed by the next Deploy.
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Deployed),
            ("web".to_owned(), NodeStatus::Deployed)
        ]
    );
    let listed = store.read(&who, &ServicesQuery::default()).unwrap();
    assert_eq!(
        listed
            .services
            .iter()
            .map(|listing| (listing.service.name.as_str(), listing.change))
            .collect::<Vec<_>>(),
        [("api", None), ("web", Some(ReviewLifecycleKind::Delete))]
    );
    assert_eq!(changed(&store, &who), ["web"]);
    let removed = store
        .read(
            &who,
            &ServiceQuery {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(removed.values["image"], json!("nginx:1"));

    // The Deploy removes it; once confirmed, it is gone.
    admit(&store, &who, 2, &[], None).unwrap();
    let claimed = store.claim(&id(2), &a).unwrap();
    assert_eq!(claimed.intent.target.len(), 1);
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store.record(&id(2), &a, succeeded(&["web"])).unwrap();
    let listed = store.read(&who, &ServicesQuery::default()).unwrap();
    assert_eq!(listed.services.len(), 1);
    assert!(changed(&store, &who).is_empty());
}

#[test]
fn renaming_a_deployed_service_is_a_staged_change_discard_undoes() {
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    store
        .write(
            &who,
            &Command::RenameService(RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("front").unwrap(),
            }),
        )
        .unwrap();
    let change = diff(&store, &who).changes.remove(0);
    assert_eq!(
        (change.name.as_str(), change.settings[0].path.as_str()),
        ("front", "front.name")
    );
    assert_eq!(
        (&change.settings[0].before, &change.settings[0].after),
        (&json!("web"), &json!("front"))
    );

    store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse("front").unwrap()),
                version: None,
            },
        )
        .unwrap();
    assert!(changed(&store, &who).is_empty());
}

#[test]
fn a_successful_deploy_applies_a_rename_the_runtime_had_nothing_to_do_for() {
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    store
        .write(
            &who,
            &Command::RenameService(RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("front").unwrap(),
            }),
        )
        .unwrap();
    assert_eq!(changed(&store, &who), ["front"]);
    admit(&store, &who, 2, &[], None).unwrap();
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&[])))
        .unwrap();
    // Nothing ran, yet the Deploy covered the rename: Applied State holds it.
    store.record(&id(2), &a, succeeded(&[])).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Applied);
    assert!(changed(&store, &who).is_empty());
}

#[test]
fn an_environments_namespace_is_the_one_its_deployments_use() {
    let (store, who) = shop();
    let query: Query = serde_json::from_value(json!({"query": "namespace"})).unwrap();
    let View::Namespace(before) = store.read(&who, &query).unwrap() else {
        panic!("a namespace query answers a namespace view");
    };
    assert_eq!(before.namespace.as_str(), "shop-production");
    admit(&store, &who, 1, &[], None).unwrap();
    let after = store.read(&who, &NamespaceQuery::default()).unwrap();
    assert_eq!(after, before);
    let stranger = Actor::system(OrganizationId::parse("other").unwrap());
    assert_eq!(
        code(store.read(&stranger, &NamespaceQuery::default())),
        RpcErrorCode::NotFound
    );
}

#[test]
fn each_service_builds_from_its_own_upload_and_cloud_keeps_it() {
    let (store, who) = shop();
    for (n, name) in [(6, "front"), (7, "back")] {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(format!("00000000-0000-4000-8000-00000000000{n}"))
                        .unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    image: None,
                    template: None,
                },
            )
            .unwrap();
    }
    let upload = |c: char| UploadedSource {
        digest: ployz_core::UploadDigest::parse(c.to_string().repeat(64)).unwrap(),
        base: None,
        uploader: None,
    };
    let deploy = |n: u8, services: &[&str], upload: Option<UploadedSource>| {
        store.write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id(n),
                environment: EnvironmentRef::default(),
                services: services
                    .iter()
                    .map(|name| ServiceName::parse(*name).unwrap())
                    .collect(),
                version: None,
                upload: upload.map(Box::new),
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
    };
    let a = runner("cli-a");
    let end = |n: u8| {
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::NotExecuted("stopped".into()))
            .unwrap();
    };
    let kept = |deployments: &[u8]| -> Vec<bool> {
        store
            .read(
                &who,
                &ployz_store::UploadsQuery {
                    deployments: deployments.iter().map(|n| id(*n)).collect(),
                },
            )
            .unwrap()
            .uploads
            .iter()
            .map(|held| held.kept)
            .collect()
    };
    deploy(1, &[], Some(upload('a'))).unwrap();
    end(1);
    // An upload for back alone leaves front's.
    deploy(2, &["back"], Some(upload('b'))).unwrap();
    end(2);
    assert_eq!(kept(&[1, 2]), [true, true]);
    // Without a new upload, front builds from its own.
    assert_eq!(
        deploy(3, &["front"], None).unwrap().upload,
        Some(upload('a'))
    );
    end(3);
    // A full Deploy builds each from its own upload, and carries the newer for Cloud to
    // extract: back's, sent after front's. #3 failed, so it moved front onto nothing.
    assert_eq!(deploy(4, &[], None).unwrap().upload, Some(upload('b')));
    let own = |name: &str, c: char| (ServiceName::parse(name).unwrap(), Some(upload(c).digest));
    assert_eq!(
        store.claim(&id(4), &a).unwrap().uploads,
        std::collections::BTreeMap::from([own("back", 'b'), own("front", 'a')])
    );
    store
        .record(&id(4), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    // It doesn't make back's upload front's: back alone still builds from b.
    assert_eq!(
        deploy(40, &["back"], None).unwrap().upload,
        Some(upload('b'))
    );
    end(40);
    assert_eq!(kept(&[1, 2]), [true, true]);
    // A retry of an older Deployment ships its upload, and back's latest upload stays.
    assert_eq!(retry(&store, &who, 5, 1).unwrap().upload, Some(upload('a')));
    end(5);
    assert_eq!(kept(&[1, 2]), [true, true]);
    // A Deployment that may still run keeps its upload, however many come after it.
    deploy(6, &["back"], Some(upload('c'))).unwrap();
    store.claim(&id(6), &a).unwrap();
    for n in 7..=30 {
        deploy(n, &["front"], None).unwrap();
    }
    deploy(31, &["back"], Some(upload('d'))).unwrap();
    // A newer upload replaced back's b; Deployment 99 was never admitted.
    assert_eq!(kept(&[1, 2, 6, 31, 99]), [true, false, true, true]);
}

/// The Store with an uploaded `app` Service.
fn uploaded_app() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("app").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    (store, who)
}

/// Deploy `n` of every Service, sending `upload` if any.
fn deploy_sent(store: &ConfigStore, who: &Actor, n: u8, upload: Option<char>) -> DeploymentSummary {
    store
        .write_trusted(
            who,
            &Admit::Deploy(Deploy {
                id: id(n),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
                upload: upload.map(digested).map(Box::new),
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
        .unwrap()
}

fn digested(c: char) -> UploadedSource {
    UploadedSource {
        digest: ployz_core::UploadDigest::parse(c.to_string().repeat(64)).unwrap(),
        base: None,
        uploader: None,
    }
}

fn fail(store: &ConfigStore, n: u8) {
    let a = runner("cli-a");
    store.claim(&id(n), &a).unwrap();
    store
        .record(&id(n), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
}

fn kept_of(store: &ConfigStore, who: &Actor, deployments: &[u8]) -> Vec<bool> {
    store
        .read(
            who,
            &ployz_store::UploadsQuery {
                deployments: deployments.iter().map(|n| id(*n)).collect(),
            },
        )
        .unwrap()
        .uploads
        .iter()
        .map(|held| held.kept)
        .collect()
}

#[test]
fn a_failed_retry_of_a_released_upload_leaves_the_service_on_its_latest_upload() {
    let (store, who) = uploaded_app();
    let deploy = |n: u8, upload: Option<char>| deploy_sent(&store, &who, n, upload);
    deploy(1, Some('a'));
    fail(&store, 1);
    deploy(2, Some('b'));
    fail(&store, 2);
    deploy(3, Some('a'));
    fail(&store, 3);
    // a sent again replaced b: Cloud releases b's chunks.
    assert_eq!(kept_of(&store, &who, &[2, 3]), [false, true]);
    // The retry of b finds no upload and fails.
    retry(&store, &who, 4, 2).unwrap();
    fail(&store, 4);
    // The next settings-only Deploy builds from a, which Cloud still holds.
    let next = deploy(5, None);
    assert_eq!(next.upload, Some(digested('a')));
    let claimed = store.claim(&id(5), &runner("cli-a")).unwrap();
    assert_eq!(
        claimed.uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("app").unwrap(),
            Some(digested('a').digest)
        )])
    );
    assert_eq!(kept_of(&store, &who, &[3]), [true]);
}

#[test]
fn the_same_upload_sent_again_keeps_one_copy() {
    let (store, who) = uploaded_app();
    let deploy = |n: u8, upload: Option<char>| deploy_sent(&store, &who, n, upload);
    // `ployz up` twice with unchanged source: two Deployments send the same content.
    deploy(1, Some('a'));
    fail(&store, 1);
    deploy(2, Some('a'));
    fail(&store, 2);
    assert_eq!(kept_of(&store, &who, &[1, 2]), [false, true]);
    // A settings-only Deploy builds from it, and the one copy stays.
    assert_eq!(deploy(3, None).upload, Some(digested('a')));
    assert_eq!(kept_of(&store, &who, &[2]), [true]);
}

#[test]
fn a_reupload_stays_kept_whether_a_retry_of_an_older_upload_comes_before_or_after_it() {
    let upload = |c: char| UploadedSource {
        digest: ployz_core::UploadDigest::parse(c.to_string().repeat(64)).unwrap(),
        base: None,
        uploader: None,
    };
    // Cloud holds chunks only for the Deployments that sent an upload, and asks about those.
    for retry_first in [false, true] {
        let (store, who) = shop();
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("app").unwrap(),
                    image: None,
                    template: None,
                },
            )
            .unwrap();
        let deploy = |n: u8, upload: Option<UploadedSource>| {
            store
                .write_trusted(
                    &who,
                    &Admit::Deploy(Deploy {
                        id: id(n),
                        environment: EnvironmentRef::default(),
                        services: Vec::new(),
                        version: None,
                        upload: upload.map(Box::new),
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
                .unwrap()
        };
        let a = runner("cli-a");
        let end = |n: u8| {
            store.claim(&id(n), &a).unwrap();
            store
                .record(&id(n), &a, RunEvidence::NotExecuted("stopped".into()))
                .unwrap();
        };
        let kept = |deployments: &[u8]| -> Vec<bool> {
            store
                .read(
                    &who,
                    &ployz_store::UploadsQuery {
                        deployments: deployments.iter().map(|n| id(*n)).collect(),
                    },
                )
                .unwrap()
                .uploads
                .iter()
                .map(|held| held.kept)
                .collect()
        };
        deploy(1, Some(upload('a')));
        end(1);
        // A second upload fails.
        deploy(2, Some(upload('b')));
        end(2);
        if retry_first {
            // Its retry builds b again, then the user uploads a again: the newest upload wins.
            retry(&store, &who, 3, 2).unwrap();
            end(3);
            deploy(4, Some(upload('a')));
            end(4);
            // #4 sent a again: one copy of a stays.
            assert_eq!(kept(&[1, 2, 4]), [false, false, true]);
        } else {
            // The user uploads a again, then retries the failed one: a is still the newest
            // upload, kept once. The failed retry moved the Service onto nothing, so b goes.
            deploy(3, Some(upload('a')));
            end(3);
            retry(&store, &who, 4, 2).unwrap();
            end(4);
            assert_eq!(kept(&[1, 2, 3]), [false, false, true]);
        }
    }
}

#[test]
fn an_upload_is_recorded_kept_for_later_deployments_and_its_receipts_come_back() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("app").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    let upload = UploadedSource {
        digest: ployz_core::UploadDigest::parse("d".repeat(64)).unwrap(),
        base: Some(UploadBase {
            commit: backend::sha(&"c".repeat(40)),
            changed: true,
        }),
        uploader: None,
    };
    let with = |n: u8, upload: Option<UploadedSource>| {
        store.write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id(n),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
                upload: upload.map(Box::new),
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
            &ployz_store::Trusted::default(),
        )
    };
    // A digest is a lowercase sha256, checked as it is read.
    let mut bad = serde_json::to_value(&upload).unwrap();
    bad["digest"] = json!("D".repeat(64));
    assert!(serde_json::from_value::<UploadedSource>(bad).is_err());
    let first = with(1, Some(upload.clone())).unwrap();
    assert_eq!(first.upload.as_ref(), Some(&upload));
    let a = runner("cli-a");
    let claimed = store.claim(&id(1), &a).unwrap();
    // The runner prepares the Service without a source from the lowering input.
    assert!(
        claimed
            .intent
            .target
            .iter()
            .all(|spec| spec.name.as_str() != "app")
    );
    assert_eq!(
        claimed.input["snapshots"][2]["config"]["source"]["type"],
        json!("empty")
    );
    assert!(claimed.receipts.is_empty());
    let receipt = json!({"fingerprint": "f".repeat(64)});
    let built =
        |receipt: Value| RunEvidence::Built([(ServiceName::parse("app").unwrap(), receipt)].into());
    assert_eq!(
        code(store.record(&id(1), &runner("cli-b"), built(receipt.clone()))),
        RpcErrorCode::Conflict
    );
    assert_eq!(
        code(store.record(&id(1), &a, built(json!("image")))),
        RpcErrorCode::InvalidArgument
    );
    store.record(&id(1), &a, built(receipt.clone())).unwrap();
    // Built from an upload, it lists as uploaded, not empty.
    let listed = store
        .read(&who, &ployz_store::ServicesQuery::default())
        .unwrap();
    let app = listed
        .services
        .iter()
        .find(|listing| listing.service.name.as_str() == "app")
        .unwrap();
    assert_eq!(app.source, ployz_store::SourceKind::Uploaded);
    store
        .record(&id(1), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    // A later Deployment without a new upload keeps building from the latest one.
    let second = with(2, None).unwrap();
    assert_eq!(second.upload.as_ref(), Some(&upload));
    let claimed = store.claim(&id(2), &a).unwrap();
    assert_eq!(
        claimed.receipts.get(&ServiceName::parse("app").unwrap()),
        Some(&vec![receipt.clone()])
    );
    assert_eq!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
            .unwrap()
            .deployment
            .upload,
        Some(upload.clone())
    );
    // A retry ships the failed one's upload, not the Environment's latest.
    store
        .record(&id(2), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    let mut newer = upload.clone();
    newer.digest = ployz_core::UploadDigest::parse("e".repeat(64)).unwrap();
    with(3, Some(newer)).unwrap();
    assert_eq!(
        retry(&store, &who, 4, 1).unwrap().upload,
        Some(upload.clone())
    );
    // Once no Service builds from an upload, a Deployment carries none.
    store
        .write(
            &who,
            &RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("app").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(with(6, None).unwrap().upload, None);
    // Another Environment of the Project without its own receipt borrows this one;
    // preparation reuses it only if its fingerprint matches.
    let staging = EnvironmentRef {
        project: None,
        environment: Some(ployz_store::EnvironmentName::parse("staging").unwrap()),
    };
    store
        .write(
            &who,
            &ployz_store::CreateEnvironment {
                id: EnvironmentId::parse("00000000-0000-4000-8000-000000000099").unwrap(),
                project: None,
                name: ployz_store::EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000098").unwrap(),
                environment: staging.clone(),
                name: ServiceName::parse("app").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id(5),
                environment: staging,
                services: Vec::new(),
                version: None,
                upload: Some(Box::new(upload)),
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
            &ployz_store::Trusted::default(),
        )
        .unwrap();
    assert_eq!(
        store.claim(&id(5), &a).unwrap().receipts[&ServiceName::parse("app").unwrap()],
        [receipt]
    );
}

#[test]
fn cloud_names_the_uploader_and_uploaded_builds_report_like_git_ones() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("app").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    let app = ServiceName::parse("app").unwrap();
    let upload = |uploader: Option<&str>| UploadedSource {
        digest: ployz_core::UploadDigest::parse("d".repeat(64)).unwrap(),
        base: None,
        uploader: uploader.map(|name| Principal::parse(name).unwrap()),
    };
    let admit = |n: u8, who: &Actor| {
        let command = Command::Admit(Admit::Deploy(Deploy {
            id: id(n),
            environment: EnvironmentRef::default(),
            services: Vec::new(),
            version: None,
            // A caller can't name the uploader: only Cloud's authentication does.
            upload: Some(Box::new(upload(Some("mallory")))),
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
        }));
        // Cloud names who acts and what they hold; the Deployment records them as its
        // admitter and uploader.
        let held = Trusted {
            permissions: Some(Permission::ALL.iter().copied().collect()),
            ..Trusted::default()
        };
        let Written::Deployment(summary) = store.write_trusted(who, &command, &held).unwrap()
        else {
            panic!("an admit writes a Deployment");
        };
        summary
    };
    let nick = Actor {
        principal: Some(Principal::parse("nick").unwrap()),
        ..who.clone()
    };
    let admitted = admit(1, &nick);
    assert_eq!(admitted.upload, Some(upload(Some("nick"))));
    assert_eq!(admitted.admitted_by, nick.principal);
    assert!(admitted.admitted_at > 0);
    assert_eq!((admitted.started_at, admitted.ended_at), (None, None));
    assert_eq!(admit(2, &who).upload, Some(upload(None)));
    let a = runner("cloud-a");
    let claimed = store.claim(&id(2), &a).unwrap();
    assert_eq!(
        claimed.uploads,
        std::collections::BTreeMap::from([(app.clone(), Some(upload(None).digest))])
    );
    assert!(claimed.sources.is_empty());
    let report = |status| {
        RunEvidence::Build(ployz_store::BuildReport {
            service: app.clone(),
            status,
            message: None,
            log: "GitHub can't build uploaded source\n".into(),
            server: None,
        })
    };
    store
        .record(&id(2), &a, report(ployz_store::BuildStatus::Building))
        .unwrap();
    store
        .record(&id(2), &a, report(ployz_store::BuildStatus::Failed))
        .unwrap();
    store
        .record(&id(2), &a, RunEvidence::UploadNeeded(vec![app.clone()]))
        .unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
    assert_eq!(view.builds.len(), 1);
    assert_eq!(view.builds[0].commit, None);
    assert_eq!(view.builds[0].status, ployz_store::BuildStatus::Failed);
    let Some(ployz_store::Outcome::NotExecuted { needs_upload, .. }) = view.deployment.outcome
    else {
        panic!("nothing executed");
    };
    assert_eq!(needs_upload, vec![app]);
    // A retry keeps the upload's provenance.
    assert_eq!(
        retry(&store, &who, 3, 2).unwrap().upload,
        Some(upload(None))
    );
}

#[test]
fn a_deploy_message_shows_on_the_deployment_and_its_retry() {
    let (store, who) = shop();
    let admit = |n: u8, message: String| {
        store.write(
            &who,
            &Admit::Deploy(Deploy {
                id: id(n),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: Some(message),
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
    };
    let too_long = admit(1, "x".repeat(501)).unwrap_err();
    assert_eq!(too_long.code, RpcErrorCode::InvalidArgument);
    let admitted = admit(1, "  Ship the new header  ".into()).unwrap();
    assert_eq!(admitted.message.as_deref(), Some("Ship the new header"));
    store
        .write(&who, &ployz_store::Cancel { deployment: id(1) })
        .unwrap();
    let retried = store
        .write(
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
        )
        .unwrap();
    assert_eq!(retried.message.as_deref(), Some("Ship the new header"));
    let shown = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap();
    assert_eq!(
        shown.deployment.message.as_deref(),
        Some("Ship the new header")
    );
}

#[test]
fn deploying_a_service_with_nothing_to_run_is_refused_naming_it() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("blank").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    let refused = admit(&store, &who, 1, &[], None).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert_eq!(
        refused.message,
        "blank has nothing to run yet: add an image or connect a repository"
    );
    assert_eq!(refused.details["service"], "blank");
    // Deploying other Services leaves it out.
    admit(&store, &who, 1, &["web"], None).unwrap();
}

#[test]
fn live_commands_find_containers_by_the_runtime_name_that_deployed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    // A staged Private DNS change isn't live until it deploys.
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.privateDns").unwrap(),
                    value: json!("front"),
                }],
            },
        )
        .unwrap();
    let web = ployz_core::ServiceName::parse("web").unwrap();
    let namespace = store.read(&who, &NamespaceQuery::default()).unwrap();
    assert_eq!(namespace.services.get(&web), Some(&web));
    let deployment = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(deployment.runtime_names.get(&web), Some(&web));
}

#[test]
fn a_deployment_is_found_by_its_number() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let by_number = |number| {
        store.read(
            &who,
            &ployz_store::NumberedDeploymentQuery {
                environment: EnvironmentRef::default(),
                number: Some(number),
            },
        )
    };
    assert_eq!(by_number(1).unwrap().deployment.id, id(1));
    assert_eq!(code(by_number(2)), RpcErrorCode::NotFound);
}

#[test]
fn unclaimed_lists_queued_deployments_no_runner_took() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let later = i64::MAX;
    let unclaimed = store.unclaimed(later).unwrap();
    assert_eq!(
        unclaimed
            .iter()
            .map(|unclaimed| &unclaimed.deployment)
            .collect::<Vec<_>>(),
        [&id(1)]
    );
    assert!(store.unclaimed(0).unwrap().is_empty());
    store.claim(&id(1), &runner("runner-a")).unwrap();
    assert!(store.unclaimed(later).unwrap().is_empty());
}

#[test]
fn sources_of_an_unknown_deployment_are_not_found() {
    let (store, _) = shop();
    assert_eq!(code(store.sources(&id(9))), RpcErrorCode::NotFound);
}

#[test]
fn a_service_confirmed_mid_run_stays_deployed_when_the_runner_is_lost() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    let web = ServiceName::parse("web").unwrap();
    assert_eq!(
        code(store.record(&id(1), &a, RunEvidence::Confirmed(vec![web.clone()]))),
        RpcErrorCode::Conflict
    );
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Confirmed(vec![web]))
        .unwrap();
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Pending),
            ("web".to_owned(), NodeStatus::Deployed)
        ]
    );
    store.record(&id(1), &a, RunEvidence::Abandoned).unwrap();
    assert_eq!(
        nodes(&store, &who, 1),
        [
            ("api".to_owned(), NodeStatus::Unknown),
            ("web".to_owned(), NodeStatus::Deployed)
        ]
    );
    // web is in Applied State: only api is still to deploy.
    assert_eq!(changed(&store, &who), ["api"]);
}

fn rewrite_run(url: &str, n: u8, rewrite: impl FnOnce(&mut Value)) {
    let id = id(n);
    let select = "SELECT run FROM config_deployment WHERE id = ";
    let update = "UPDATE config_deployment SET run = ";
    match url.strip_prefix("sqlite:") {
        Some(path) => {
            let db = rusqlite::Connection::open(path).unwrap();
            let text: String = db
                .query_row(&format!("{select}?1"), [id.as_str()], |row| row.get(0))
                .unwrap();
            let mut run = serde_json::from_str(&text).unwrap();
            rewrite(&mut run);
            db.execute(
                &format!("{update}?1 WHERE id = ?2"),
                [run.to_string().as_str(), id.as_str()],
            )
            .unwrap();
        }
        None => {
            let mut db = postgres::Client::connect(url, postgres::NoTls).unwrap();
            let text: String = db
                .query_one(&format!("{select}$1"), &[&id.as_str()])
                .unwrap()
                .get(0);
            let mut run = serde_json::from_str(&text).unwrap();
            rewrite(&mut run);
            db.execute(
                &format!("{update}$1 WHERE id = $2"),
                &[&run.to_string(), &id.as_str()],
            )
            .unwrap();
        }
    }
}

#[test]
fn a_preview_recorded_with_hook_environment_still_matches_its_replay_and_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    admit(&store, &who, 1, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    let run_web = json!({
        "type": "run_container", "machine_id": "a".repeat(32), "skip_health_monitor": false,
        "spec": {
            "service_id": "c".repeat(32), "name": "web", "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "nginx:1", "pull_policy": "missing"},
            "pre_deploy": {"command": ["migrate"], "environment": {"DATABASE_URL": "hook-secret"}}
        }
    });
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": [{"index": 0, "machine_id": "a".repeat(32), "service_name": "web",
            "operation": run_web, "status": {"type": "pending"}}],
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview.clone()))
        .unwrap();
    rewrite_run(&url, 1, |run| {
        run["preview"]["operations"][0]["operation"]["spec"]["pre_deploy"]["environment"] =
            json!({"DATABASE_URL": "hook-secret"});
    });

    store
        .record(&id(1), &a, RunEvidence::Prepared(preview))
        .unwrap();
    let executed = store
        .record(
            &id(1),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({"type": "success", "completed": [run_web]}))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(executed.status, DeploymentStatus::Applied);
}

#[test]
fn deleted_config_discard_does_not_target_same_name_replacement() {
    let (store, who) = shop();
    sentry(&store, &who);
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    let query = |selector: &str| ployz_store::ConfigItemQuery {
        environment: EnvironmentRef::default(),
        config: ployz_store::ConfigRef::parse(selector).unwrap(),
    };
    let old = store.read(&who, &query("sentry")).unwrap();
    let old_selector = format!("@{}", old.config.config.id);
    store
        .write(
            &who,
            &DeleteConfig {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("sentry").unwrap(),
            },
        )
        .unwrap();
    let replacement = ConfigId::parse("00000000-0000-4000-8000-000000000010").unwrap();
    store
        .write(
            &who,
            &CreateConfig {
                id: replacement.clone(),
                environment: EnvironmentRef::default(),
                name: ConfigName::parse("sentry").unwrap(),
                mounts: vec![],
            },
        )
        .unwrap();
    put_sentry(&store, &who, "REPLACEMENT_TEXT_MUST_SURVIVE");
    let before = store.read(&who, &ConfigsQuery::default()).unwrap();
    assert_eq!(
        before
            .configs
            .iter()
            .filter(|c| c.config.name.as_str() == "sentry")
            .count(),
        2
    );
    let replacement_before = store.read(&who, &query("sentry")).unwrap();
    assert_eq!(replacement_before.config.config.id, replacement);
    assert_eq!(
        store.read(&who, &query(&old_selector)).unwrap().contents,
        old.contents
    );
    let discard = |path: &str| {
        store.write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse(path).unwrap()),
                version: None,
            },
        )
    };
    assert_eq!(
        discard("configs.sentry").unwrap_err().code,
        RpcErrorCode::Ambiguous
    );
    assert_eq!(
        discard(&format!("configs.{old_selector}"))
            .unwrap_err()
            .code,
        RpcErrorCode::Conflict
    );
    assert_eq!(store.read(&who, &ConfigsQuery::default()).unwrap(), before);
    assert_eq!(
        store.read(&who, &query("sentry")).unwrap(),
        replacement_before
    );
    let missing = "@00000000-0000-4000-8000-000000000099";
    assert_eq!(
        store.read(&who, &query(missing)).unwrap_err().code,
        RpcErrorCode::NotFound
    );
    discard(&format!("configs.@{replacement}")).unwrap();
    assert_eq!(
        store
            .read(&who, &query(&format!("@{replacement}")))
            .unwrap_err()
            .code,
        RpcErrorCode::NotFound
    );
    discard(&format!("configs.{old_selector}")).unwrap();
    assert_eq!(
        store.read(&who, &query(&old_selector)).unwrap().contents,
        old.contents
    );
}

#[test]
fn discard_config_mount_preserves_same_name_replacement() {
    let (store, who) = shop();
    sentry(&store, &who);
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    store
        .write(
            &who,
            &DeleteConfig {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("sentry").unwrap(),
            },
        )
        .unwrap();
    let replacement = ConfigId::parse("00000000-0000-4000-8000-000000000010").unwrap();
    store
        .write(
            &who,
            &CreateConfig {
                id: replacement.clone(),
                environment: EnvironmentRef::default(),
                name: ConfigName::parse("sentry").unwrap(),
                mounts: vec![ConfigMountAt {
                    service: ServiceName::parse("web").unwrap(),
                    dir: "/etc/replacement".into(),
                }],
            },
        )
        .unwrap();
    put_sentry(&store, &who, "REPLACEMENT_TEXT_MUST_SURVIVE");
    let query = ployz_store::ConfigItemQuery {
        environment: EnvironmentRef::default(),
        config: replacement.into(),
    };
    let before = store.read(&who, &query).unwrap();
    let review = diff(&store, &who);
    let web = review
        .changes
        .iter()
        .find(|change| change.name == "web")
        .unwrap();
    let removed = web
        .settings
        .iter()
        .find(|row| row.before == json!("/etc/sentry") && row.after.is_null())
        .unwrap();
    let result = store.write(
        &who,
        &Discard {
            paths: Vec::new(),
            environment: EnvironmentRef::default(),
            target: Some(ployz_store::DiscardTarget::Head),
            path: Some(SettingPath::parse(&removed.path).unwrap()),
            version: Some(review.version.clone()),
        },
    );
    assert_eq!(result.unwrap_err().code, ployz_core::RpcErrorCode::Conflict);
    assert_eq!(removed.config_name.as_ref().unwrap().as_str(), "sentry");
    let ambiguous = store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse("web.configs.sentry").unwrap()),
                version: None,
            },
        )
        .unwrap_err();
    assert_eq!(ambiguous.code, ployz_core::RpcErrorCode::Ambiguous);
    assert_eq!(
        ambiguous.details["valid_children"],
        json!([
            "configs.@00000000-0000-4000-8000-000000000009",
            "configs.@00000000-0000-4000-8000-000000000010",
        ])
    );
    let after = store.read(&who, &query).unwrap();
    assert_eq!(diff(&store, &who), review);
    assert_eq!(after.contents, before.contents);
    assert_eq!(
        after.config.mounts, before.config.mounts,
        "Discarding A's deleted mount must preserve B's independently authored replacement mount"
    );
}

/// Cloud's evidence that nothing runs beyond what the Environment holds.
fn nothing_else_runs() -> Option<RunningObservation> {
    Some(RunningObservation::default())
}

fn deploy_as(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    approval: Approval,
) -> Result<DeploymentSummary, RpcError> {
    deploy_trusted(
        store,
        who,
        n,
        &Trusted {
            approval,
            running: nothing_else_runs(),
            ..Trusted::default()
        },
    )
}

fn agent_deploys(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    approval: Approval,
) -> Result<DeploymentSummary, RpcError> {
    deploy_trusted(
        store,
        who,
        n,
        &Trusted {
            approval,
            asks: Asks::EveryDeploy,
            running: nothing_else_runs(),
            ..Trusted::default()
        },
    )
}

fn deploy_trusted(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    deploy_choosing(store, who, n, trusted, |_| {})
}

/// A Deploy of every Service under `trusted`, as `choose` sets its prune choice.
fn deploy_choosing(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    trusted: &Trusted,
    choose: impl FnOnce(&mut Deploy),
) -> Result<DeploymentSummary, RpcError> {
    let mut deploy = Deploy {
        id: id(n),
        environment: EnvironmentRef::default(),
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
    };
    choose(&mut deploy);
    store.write_trusted(who, &Admit::Deploy(deploy), trusted)
}

/// Cloud's evidence for a Deploy token: its grant leaves out `changes:destroy`.
fn deploy_token() -> Trusted {
    Trusted {
        permissions: Some(
            Permission::ALL
                .iter()
                .copied()
                .filter(|permission| *permission != Permission::ChangesDestroy)
                .collect(),
        ),
        ..Trusted::default()
    }
}

/// Cloud's evidence that the Servers run `services` in shop-production: `web`,
/// `api`, and any the Environment never held.
fn running(services: &[&str]) -> Option<RunningObservation> {
    Some(RunningObservation {
        services: services
            .iter()
            .map(|service| QualifiedService::parse(format!("shop-production/{service}")).unwrap())
            .chain([QualifiedService::parse("other-production/extra2").unwrap()])
            .collect(),
        unanswered: Vec::new(),
        failure: None,
        dropped: Vec::new(),
    })
}

fn removes(services: &[&str]) -> Vec<(String, String)> {
    services
        .iter()
        .map(|service| ("removes_service".to_owned(), (*service).to_owned()))
        .collect()
}

fn effects(refused: &RpcError) -> Vec<(String, String)> {
    refused.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|effect| {
            (
                effect["kind"].as_str().unwrap().to_owned(),
                effect["name"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn a_deploy_token_cant_prune_what_its_environment_never_held() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    let token = |running| Trusted {
        running,
        ..deploy_token()
    };
    let refused =
        deploy_trusted(&store, &who, 2, &token(running(&["web", "api", "extra2"]))).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert!(
        refused
            .message
            .starts_with("You can't destroy anything here"),
        "{}",
        refused.message
    );
    assert!(refused.message.contains("extra2"), "{}", refused.message);
    assert!(
        refused.message.contains("--no-prune"),
        "{}",
        refused.message
    );
    assert_eq!(refused.details["next"], "ployz deploy --no-prune");
    // When Cloud couldn't look, it can't tell the prune removes nothing.
    let unseen = deploy_trusted(&store, &who, 2, &token(None)).unwrap_err();
    assert_eq!(unseen.code.as_str(), "forbidden", "{unseen:?}");
    assert!(unseen.message.contains("--no-prune"), "{}", unseen.message);
    // An older client's explicit prune is refused too.
    let older = deploy_choosing(&store, &who, 2, &token(running(&["extra2"])), |deploy| {
        deploy.prune = true;
    })
    .unwrap_err();
    assert_eq!(older.code.as_str(), "forbidden");
    // Keeping them, or a prune that removes nothing, deploys.
    let kept = deploy_choosing(&store, &who, 2, &token(None), |deploy| {
        deploy.no_prune = true
    })
    .unwrap();
    assert!(!kept.prune);
    cancel(&store, &who, 2).unwrap();
    assert!(
        deploy_trusted(&store, &who, 3, &token(running(&["web", "api"])))
            .unwrap()
            .prune
    );
}

#[test]
fn an_agents_ask_names_each_service_its_prune_removes_and_its_approval_binds_them() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    let agent = |approval, running| Trusted {
        approval,
        asks: Asks::EveryDeploy,
        running,
        ..Trusted::default()
    };
    let asked = deploy_trusted(
        &store,
        &who,
        2,
        &agent(Approval::Required, running(&["web", "api", "extra2"])),
    )
    .unwrap_err();
    assert_eq!(effects(&asked), removes(&["extra2"]), "{asked:?}");
    assert_eq!(asked.details.get("prunes"), None);
    // Unseen, the ask says it prunes without naming what.
    let unseen = deploy_trusted(&store, &who, 2, &agent(Approval::Required, None)).unwrap_err();
    assert_eq!(unseen.details["prunes"], true, "{unseen:?}");
    let keep = |deploy: &mut Deploy| deploy.no_prune = true;
    let keeps =
        deploy_choosing(&store, &who, 2, &agent(Approval::Required, None), keep).unwrap_err();
    assert_eq!(keeps.details.get("prunes"), None, "{keeps:?}");
    // Approving the Deploy that keeps them doesn't admit the one that prunes.
    let refused = deploy_trusted(&store, &who, 2, &agent(approved(&keeps), None)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    let pruning = deploy_trusted(
        &store,
        &who,
        2,
        &agent(approved(&asked), running(&["web", "api", "extra2"])),
    )
    .unwrap();
    assert!(pruning.prune);
}

#[test]
fn a_prune_that_removes_a_service_asks_first_though_nothing_else_destroys() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let person = |approval| Trusted {
        approval,
        running: running(&["web", "api", "extra2"]),
        ..Trusted::default()
    };
    let asked = deploy_trusted(&store, &who, 2, &person(Approval::Required)).unwrap_err();
    assert_eq!(asked.code.as_str(), "approval_required", "{asked:?}");
    assert_eq!(effects(&asked), removes(&["extra2"]));
    assert!(
        deploy_trusted(&store, &who, 2, &person(approved(&asked)))
            .unwrap()
            .prune
    );
}

#[test]
fn a_renamed_service_runs_as_its_old_name_so_a_deploy_token_still_deploys() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    store
        .write(
            &who,
            &RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("frontend").unwrap(),
            },
        )
        .unwrap();
    let token = Trusted {
        running: running(&["web", "api"]),
        ..deploy_token()
    };
    assert!(deploy_trusted(&store, &who, 2, &token).unwrap().prune);
}

#[test]
fn a_server_that_didnt_answer_leaves_the_prune_unseen() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let partial = |services: &[&str]| {
        running(services).map(|running| RunningObservation {
            unanswered: vec![MachineId::parse("e".repeat(32)).unwrap()],
            ..running
        })
    };
    let token = Trusted {
        running: partial(&["web", "api"]),
        ..deploy_token()
    };
    let refused = deploy_trusted(&store, &who, 2, &token).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert!(
        refused.message.contains("--no-prune"),
        "{}",
        refused.message
    );
    let agent = Trusted {
        approval: Approval::Required,
        asks: Asks::EveryDeploy,
        running: partial(&["web", "api", "extra2"]),
        ..Trusted::default()
    };
    let asked = deploy_trusted(&store, &who, 2, &agent).unwrap_err();
    assert_eq!(effects(&asked), removes(&["extra2"]), "{asked:?}");
    assert_eq!(asked.details["prunes"], true);
}

#[test]
fn an_unseen_prune_says_which_servers_drop_large_packets() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let unanswered = |dropped: &[&str]| {
        running(&["web", "api"]).map(|running| RunningObservation {
            unanswered: vec![MachineId::parse("e".repeat(32)).unwrap()],
            dropped: dropped
                .iter()
                .map(|name| MachineName::parse(*name).unwrap())
                .collect(),
            ..running
        })
    };
    let token = Trusted {
        running: unanswered(&["machine-3"]),
        ..deploy_token()
    };
    let refused = deploy_trusted(&store, &who, 2, &token).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert!(
        refused
            .message
            .contains("(large packets to machine-3 are dropped on the mesh path)"),
        "{}",
        refused.message
    );
    let agent = |approval, dropped: &[&str]| Trusted {
        approval,
        asks: Asks::EveryDeploy,
        running: unanswered(dropped),
        ..Trusted::default()
    };
    let asked = deploy_trusted(&store, &who, 2, &agent(Approval::Required, &[])).unwrap_err();
    assert_eq!(asked.details["prunes"], true);
    assert!(asked.details.get("dropped").is_none(), "{asked:?}");
    let explained =
        deploy_trusted(&store, &who, 2, &agent(Approval::Required, &["machine-3"])).unwrap_err();
    assert_eq!(explained.details["dropped"], json!(["machine-3"]));
    // Only an explanation: the approval given without it still admits.
    assert!(
        deploy_trusted(&store, &who, 2, &agent(approved(&asked), &["machine-3"]))
            .unwrap()
            .prune
    );
}

#[test]
fn an_unseen_prune_asks_first_where_destroys_ask() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let person = Trusted {
        approval: Approval::Required,
        ..Trusted::default()
    };
    let asked = deploy_trusted(&store, &who, 2, &person).unwrap_err();
    assert_eq!(asked.code.as_str(), "approval_required", "{asked:?}");
    assert_eq!(asked.details["prunes"], true);
    assert!(
        deploy_trusted(
            &store,
            &who,
            2,
            &Trusted {
                approval: approved(&asked),
                ..person
            }
        )
        .is_ok()
    );
}

#[test]
fn a_deploy_token_cant_redeploy_a_prune_that_removes_what_runs_now() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let redeploy = |n: u8, running| {
        store.write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(n),
                deployment: id(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &Trusted {
                running,
                ..deploy_token()
            },
        )
    };
    let refused = redeploy(2, running(&["web", "api", "extra2"])).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert!(refused.message.contains("extra2"), "{}", refused.message);
    assert!(redeploy(2, running(&["web", "api"])).unwrap().prune);
}

#[test]
fn an_approval_given_while_every_server_answered_doesnt_admit_an_unseen_prune() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let agent = |approval, running| Trusted {
        approval,
        asks: Asks::EveryDeploy,
        running,
        ..Trusted::default()
    };
    let seen = deploy_trusted(
        &store,
        &who,
        2,
        &agent(Approval::Required, running(&["web", "api"])),
    )
    .unwrap_err();
    let unseen = deploy_trusted(&store, &who, 2, &agent(approved(&seen), None)).unwrap_err();
    assert_eq!(unseen.code.as_str(), "approval_required", "{unseen:?}");
    assert_eq!(unseen.details["prunes"], true);
    let redeploy = |approval, running| {
        store.write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(3),
                deployment: id(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &agent(approval, running),
        )
    };
    let seen = redeploy(Approval::Required, running(&["web", "api"])).unwrap_err();
    let unseen = redeploy(approved(&seen), None).unwrap_err();
    assert_eq!(unseen.code.as_str(), "approval_required", "{unseen:?}");
}

fn apply_both(store: &ConfigStore, who: &Actor, n: u8) {
    apply_both_with_switch(store, who, n, None);
}

fn apply_both_with_switch(store: &ConfigStore, who: &Actor, n: u8, at: Option<i64>) {
    admit(store, who, n, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(n), &a).unwrap();
    store
        .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    if at.is_some() {
        store
            .record(&id(n), &a, RunEvidence::Finishing { live_at: at })
            .unwrap();
    }
    store
        .record(&id(n), &a, succeeded(&["web", "api"]))
        .unwrap();
}

fn remove_web(store: &ConfigStore, who: &Actor) {
    store
        .write(
            who,
            &RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
}

#[test]
fn a_deploy_naming_a_service_staged_for_removal_says_a_full_deploy_removes_it() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    let refused = admit(&store, &who, 2, &["web"], None).unwrap_err();
    assert_eq!(refused.code.as_str(), "not_found");
    assert_eq!(
        refused.message,
        "Service web is staged for removal; a full Deploy removes it"
    );
    let missing = admit(&store, &who, 2, &["shop"], None).unwrap_err();
    assert_eq!(missing.message, "No Service named shop to deploy");
}

fn approved(refused: &RpcError) -> Approval {
    assert_eq!(refused.code.as_str(), "approval_required");
    let approval = refused.details["approval"].as_str().unwrap();
    Approval::Approved(ApprovalDigest::parse(approval).unwrap())
}

#[test]
fn a_deploy_that_removes_a_deployed_service_waits_for_approval() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    let refused = deploy_as(&store, &who, 2, Approval::Required).unwrap_err();
    assert_eq!(changed(&store, &who), ["web"]);
    deploy_as(&store, &who, 2, approved(&refused)).unwrap();
    assert!(changed(&store, &who).is_empty());
}

#[test]
fn a_new_deploy_asks_again_for_a_removal_still_queued() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    let refused = deploy_as(&store, &who, 2, Approval::Required).unwrap_err();
    deploy_as(&store, &who, 2, approved(&refused)).unwrap();
    set_replicas(&store, &who, "api", 2);
    let again = deploy_as(&store, &who, 3, Approval::Required).unwrap_err();
    assert_eq!(again.details["effects"][0]["name"], "web");
    assert_ne!(again.details["approval"], refused.details["approval"]);
}

#[test]
fn deploying_or_retrying_saved_state_that_destroys_asks_each_time() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    let refused = deploy_as(&store, &who, 2, Approval::Required).unwrap_err();
    deploy_as(&store, &who, 2, approved(&refused)).unwrap();
    cancel(&store, &who, 2).unwrap();
    let again = deploy_as(&store, &who, 3, Approval::Required).unwrap_err();
    assert_eq!(again.code.as_str(), "approval_required", "{again:?}");
    assert_eq!(effects(&again), removes(&["web"]));
    let retry = |approval| {
        store.write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(4),
                deployment: id(2),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &Trusted {
                approval,
                running: nothing_else_runs(),
                ..Trusted::default()
            },
        )
    };
    let asked = retry(Approval::Required).unwrap_err();
    assert_eq!(asked.code.as_str(), "approval_required", "{asked:?}");
    assert_eq!(effects(&asked), removes(&["web"]));
    retry(approved(&asked)).unwrap();
}

#[test]
fn an_agent_deploy_that_destroys_nothing_waits_for_approval() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    let refused = agent_deploys(&store, &who, 2, Approval::Required).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    assert_eq!(refused.message, "A human must approve this deploy first.");
    assert_eq!(refused.details["effects"], json!([]));
    let version = refused.details["diff"]["version"].as_str().unwrap();
    let approval = refused.details["approval"].as_str().unwrap();
    assert!(approval.starts_with(&format!("{version}:")), "{approval}");
    assert_eq!(changed(&store, &who), ["api"]);
    agent_deploys(&store, &who, 2, approved(&refused)).unwrap();
    assert!(changed(&store, &who).is_empty());
}

#[test]
fn an_agent_approval_refuses_once_the_plan_changes() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    let refused = agent_deploys(&store, &who, 2, Approval::Required).unwrap_err();
    set_replicas(&store, &who, "api", 3);
    let again = agent_deploys(&store, &who, 2, approved(&refused)).unwrap_err();
    assert_eq!(again.code.as_str(), "approval_required");
    assert_ne!(again.details["approval"], refused.details["approval"]);
}

#[test]
fn an_agent_approval_admits_one_deploy() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    let refused = agent_deploys(&store, &who, 2, Approval::Required).unwrap_err();
    let approval = approved(&refused);
    agent_deploys(&store, &who, 2, approval.clone()).unwrap();
    agent_deploys(&store, &who, 2, approval.clone()).unwrap();
    let again = agent_deploys(&store, &who, 3, approval).unwrap_err();
    assert_eq!(again.code.as_str(), "approval_required");
    assert_ne!(again.details["approval"], refused.details["approval"]);
}

fn agent_deploys_only(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    service: &str,
    approval: Approval,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Deploy(Deploy {
            id: id(n),
            environment: EnvironmentRef::default(),
            services: vec![ServiceName::parse(service).unwrap()],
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
            approval,
            asks: Asks::EveryDeploy,
            ..Trusted::default()
        },
    )
}

#[test]
fn an_agent_approval_admits_only_the_services_it_named() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "web", 2);
    set_replicas(&store, &who, "api", 2);
    let refused = agent_deploys_only(&store, &who, 2, "web", Approval::Required).unwrap_err();
    let other = agent_deploys_only(&store, &who, 2, "api", approved(&refused)).unwrap_err();
    assert_eq!(other.code.as_str(), "approval_required");
    assert_ne!(other.details["approval"], refused.details["approval"]);
    agent_deploys_only(&store, &who, 2, "web", approved(&refused)).unwrap();
}

fn agent_deploys_upload(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    upload: char,
    approval: Approval,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Deploy(Deploy {
            id: id(n),
            environment: EnvironmentRef::default(),
            services: Vec::new(),
            version: None,
            upload: Some(Box::new(UploadedSource {
                digest: ployz_core::UploadDigest::parse(upload.to_string().repeat(64)).unwrap(),
                base: None,
                uploader: None,
            })),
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
            approval,
            asks: Asks::EveryDeploy,
            ..Trusted::default()
        },
    )
}

#[test]
fn an_agent_approval_admits_only_the_upload_it_named() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    let refused = agent_deploys_upload(&store, &who, 2, 'a', Approval::Required).unwrap_err();
    let other = agent_deploys_upload(&store, &who, 2, 'b', approved(&refused)).unwrap_err();
    assert_eq!(other.code.as_str(), "approval_required");
    assert_ne!(other.details["approval"], refused.details["approval"]);
    let none = agent_deploys(&store, &who, 2, approved(&refused)).unwrap_err();
    assert_eq!(none.code.as_str(), "approval_required");
    agent_deploys_upload(&store, &who, 2, 'a', approved(&refused)).unwrap();
}

fn agent_retries(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    source: u8,
    approval: Approval,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Retry(Retry {
            id: id(n),
            deployment: id(source),
            rolls_back: None,
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        &Trusted {
            approval,
            asks: Asks::EveryDeploy,
            ..Trusted::default()
        },
    )
}

#[test]
fn a_token_outside_its_environments_is_refused_before_a_human_is_asked() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let staging = Trusted {
        approval: Approval::Required,
        asks: Asks::EveryDeploy,
        environment: Some(
            ployz_store::EnvironmentId::parse("00000000-0000-4000-8000-000000000099").unwrap(),
        ),
        ..Trusted::default()
    };
    let deploy = deploy_trusted(&store, &who, 3, &staging).unwrap_err();
    assert_eq!(deploy.code.as_str(), "forbidden", "{deploy:?}");
    assert_eq!(
        deploy.message,
        "This token can deploy only to the Environment it was made for."
    );
    let retry = store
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
            &staging,
        )
        .unwrap_err();
    assert_eq!(retry.code.as_str(), "forbidden", "{retry:?}");
    assert_eq!(
        retry.message,
        "This token can deploy only to the Environment it was made for."
    );
}

#[test]
fn an_agent_approval_admits_one_retry() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    set_replicas(&store, &who, "web", 3);
    let refused = agent_retries(&store, &who, 3, 2, Approval::Required).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    assert_eq!(refused.message, "A human must approve this redeploy first.");
    assert_eq!(refused.details["effects"], json!([]));
    assert_eq!(
        refused.details["diff"]["changes"],
        json!([]),
        "a retry ships none of the staged changes"
    );
    let version = refused.details["diff"]["version"].as_str().unwrap();
    let approval = refused.details["approval"].as_str().unwrap();
    assert!(approval.starts_with(&format!("{version}:")), "{approval}");
    agent_retries(&store, &who, 3, 2, approved(&refused)).unwrap();
    agent_retries(&store, &who, 3, 2, approved(&refused)).unwrap();
    cancel(&store, &who, 3).unwrap();
    let again = agent_retries(&store, &who, 4, 2, approved(&refused)).unwrap_err();
    assert_eq!(again.code.as_str(), "approval_required");
    assert_ne!(again.details["approval"], refused.details["approval"]);
}

#[test]
fn an_agent_deploy_of_saved_state_asks() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    publish_asking(&store, &who, Approval::Required).unwrap();
    let refused = agent_deploys(&store, &who, 2, Approval::Required).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    agent_deploys(&store, &who, 2, approved(&refused)).unwrap();
}

#[test]
fn a_deploy_that_destroys_nothing_asks_nothing_unless_an_agent_asked() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    deploy_as(&store, &who, 2, Approval::Required).unwrap();
}

#[test]
fn an_agent_save_that_destroys_nothing_asks_nothing() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    store
        .write_trusted(
            &who,
            &Command::Publish(Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            }),
            &Trusted {
                approval: Approval::Required,
                asks: Asks::EveryDeploy,
                ..Trusted::default()
            },
        )
        .unwrap();
}

fn publish_asking(
    store: &ConfigStore,
    who: &Actor,
    approval: Approval,
) -> Result<Written, RpcError> {
    store.write_trusted(
        who,
        &Command::Publish(Publish {
            id: None,
            environment: EnvironmentRef::default(),
            version: None,
            message: None,
            accept_volume_loss: Vec::new(),
            rule: None,
        }),
        &Trusted {
            approval,
            ..Trusted::default()
        },
    )
}

fn asked(refused: &RpcError) -> Vec<(Value, Value)> {
    refused.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|effect| (effect["kind"].clone(), effect["name"].clone()))
        .collect()
}

#[test]
fn removing_a_service_the_deployment_in_flight_creates_asks() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    remove_web(&store, &who);
    let refused = publish_asking(&store, &who, Approval::Required).unwrap_err();
    assert_eq!(asked(&refused), [(json!("removes_service"), json!("web"))]);
    publish_asking(&store, &who, approved(&refused)).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    let again = deploy_as(&store, &who, 2, Approval::Required).unwrap_err();
    assert_eq!(effects(&again), removes(&["web"]));
    deploy_as(&store, &who, 2, approved(&again)).unwrap();
}

#[test]
fn a_newer_queued_deployment_keeps_a_running_ones_creates_deployed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &runner("runner-a")).unwrap();
    set_replicas(&store, &who, "api", 2);
    admit(&store, &who, 2, &["api"], None).unwrap();
    remove_web(&store, &who);
    let refused = publish_asking(&store, &who, Approval::Required).unwrap_err();
    assert_eq!(asked(&refused), [(json!("removes_service"), json!("web"))]);
}

#[test]
fn a_queued_retry_keeps_a_running_deployments_creates_deployed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &runner("runner-a")).unwrap();
    admit(&store, &who, 2, &["api"], None).unwrap();
    cancel(&store, &who, 2).unwrap();
    store
        .write(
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
        )
        .unwrap();
    remove_web(&store, &who);
    let refused = publish_asking(&store, &who, Approval::Required).unwrap_err();
    assert_eq!(asked(&refused), [(json!("removes_service"), json!("web"))]);
}

#[test]
fn removing_a_volume_no_service_mounts_asks_nothing_while_its_deployment_runs() {
    let (store, who) = shop();
    let data = ployz_store::VolumeName::parse("data").unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: data.clone(),
                storage: ployz_core::config::VolumeKind::Docker {},
                shared_writes: false,
                mounts: Vec::new(),
                storage_locked: false,
                restored_from: None,
            },
        )
        .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    store
        .write(
            &who,
            &ployz_store::RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: data,
            },
        )
        .unwrap();
    assert!(diff(&store, &who).effects.is_empty());
    publish_asking(&store, &who, Approval::Required).unwrap();
}

fn failed_row(snapshots: &[Vec<OperationRow>]) -> RowState {
    let mut tracker = RowTracker::default();
    let mut last = None;
    for snapshot in snapshots {
        for change in tracker.changes(snapshot) {
            last = Some(change.state);
        }
    }
    last.unwrap()
}

#[test]
fn a_missing_image_reads_as_one_sentence_at_the_pull_step() {
    let docker = "Docker responded with status code 404: failed to resolve reference \"docker.io/library/nginx:doesnotexist-soak\": docker.io/library/nginx:doesnotexist-soak: not found";
    let pull = json!({"type": "failed", "error": {
        "type": "machine", "action": "PullImage",
        "error": {
            "code": "not_found",
            "message": "image pull failed",
            "details": {"missing_image": "nginx:doesnotexist-soak"},
            "cause": [docker],
        }
    }});
    let RowState::Failed {
        reason,
        cause,
        step,
        ..
    } = failed_row(&[progress(&[("web", "alpha", pull)])])
    else {
        panic!("expected a failed row");
    };
    assert_eq!(
        reason,
        "Image nginx:doesnotexist-soak not found, or its registry needs credentials"
    );
    assert_eq!(cause, vec![docker.to_owned()]);
    assert_eq!(step, Some(FailedAt::Pull));
}

#[test]
fn a_full_disk_names_itself_and_says_to_free_space_and_keeps_dockers_error() {
    let docker = "Docker stream error: failed to extract layer: failed to Lchown \"/var/lib/containerd/tmpmounts/m/usr/share/locale/zh_CN/LC_MESSAGES/shadow.mo\" for UID 0, GID 0: no such file or directory";
    let pull = json!({"type": "failed", "error": {
        "type": "machine", "action": "PullImage",
        "error": {
            "code": "internal",
            "message": "The Server's disk is full: 48 MB free under /var/lib/docker",
            "details": {"disk_full": {"docker_root": "/var/lib/docker", "free_bytes": 48_000_000}},
            "cause": [docker],
        }
    }});
    let RowState::Failed {
        reason,
        cause,
        step,
        ..
    } = failed_row(&[progress(&[("web", "alpha", pull)])])
    else {
        panic!("expected a failed row");
    };
    // The row is one Server's, so it names that Server.
    assert_eq!(
        reason,
        "Server alpha's disk is full: 48 MB free under /var/lib/docker. Free space there, then deploy again"
    );
    assert_eq!(cause, vec![docker.to_owned()]);
    assert_eq!(step, Some(FailedAt::DiskFull));
}

/// Several Servers ran the deploy and one filled up: the reason says which.
#[test]
fn a_full_disk_names_the_server_that_ran_out() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    let prepared: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": [{
            "index": 0, "machine_id": "a".repeat(32), "machine_name": "machine-3",
            "service_name": "web", "operation": operation("web"), "status": {"type": "pending"}
        }],
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(prepared))
        .unwrap();
    let full = json!({
        "type": "machine", "action": "PullImage",
        "error": {
            "code": "internal",
            "message": "The Server's disk is full: 0 MB free under /var/lib/containerd",
            "details": {"disk_full": {"docker_root": "/var/lib/containerd", "free_bytes": 0}},
            "cause": ["Docker stream error: failed to copy: no space left on device"],
        }
    });
    let executed = RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [],
            "failed": {"type": "operation", "operation": operation("web"), "error": full},
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(1), &a, executed).unwrap();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    let Some(ployz_store::Outcome::Executed { reason, .. }) = view.deployment.outcome else {
        panic!("an executed outcome");
    };
    assert_eq!(
        reason.as_deref(),
        Some(
            "Server machine-3's disk is full: 0 MB free under /var/lib/containerd. Free space there, then deploy again"
        )
    );
}

#[test]
fn a_failed_row_records_the_step_it_failed_at() {
    let health = json!({"type": "failed", "error": {
        "type": "health", "container_id": "c".repeat(64), "failure": {"type": "cancelled"}
    }});
    let RowState::Failed { step, log, .. } = failed_row(&[progress(&[("web", "alpha", health)])])
    else {
        panic!("expected a failed row");
    };
    assert_eq!(step, Some(FailedAt::Health));
    assert_eq!(
        log,
        Some(LogText::Withheld {
            why: Withheld::Unanswered
        })
    );
    let inspect = json!({"type": "failed", "error": {
        "type": "machine", "action": "InspectContainer",
        "error": {"code": "internal", "message": "gone", "details": {}}
    }});
    let state = failed_row(&[
        progress(&[("web", "alpha", waiting(1_000))]),
        progress(&[("web", "alpha", inspect.clone())]),
    ]);
    assert!(
        matches!(
            state,
            RowState::Failed {
                step: Some(FailedAt::Health),
                ..
            }
        ),
        "an error without a step falls back to the last phase: {state:?}"
    );
    let state = failed_row(&[progress(&[("web", "alpha", inspect)])]);
    assert!(
        matches!(
            state,
            RowState::Failed {
                step: None,
                log: None,
                ..
            }
        ),
        "{state:?}"
    );
}

#[test]
fn a_raw_tail_stored_before_scrubbing_is_never_shown() {
    let stored = json!({
        "state": "failed", "reason": "Deploy failed", "cause": [],
        "log": ["DATABASE_URL=postgres://app:raw-secret@db/app"]
    });
    let state: RowState = serde_json::from_value(stored).unwrap();
    assert_eq!(
        state,
        RowState::Failed {
            reason: "Deploy failed".into(),
            cause: Vec::new(),
            step: None,
            log: Some(LogText::Withheld {
                why: Withheld::NoSecretContext
            }),
            unanswered: false,
            out_of_memory: None,
            stopped_by: StoppedBy::Nothing,
        }
    );
    let reserialized = serde_json::to_string(&state).unwrap();
    assert!(!reserialized.contains("raw-secret"), "{reserialized}");
    let empty: RowState = serde_json::from_value(json!({
        "state": "failed", "reason": "Deploy failed", "cause": [], "log": []
    }))
    .unwrap();
    assert!(matches!(empty, RowState::Failed { log: None, .. }));
}

fn without_approvals(approval: Approval) -> Trusted {
    Trusted {
        approval,
        permissions: Some(
            Permission::ALL
                .iter()
                .copied()
                .filter(|permission| *permission != Permission::EnvironmentsApprovals)
                .collect(),
        ),
        ..Trusted::default()
    }
}

#[test]
fn a_members_deploy_into_production_ships_unasked_when_cloud_requires_nothing() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    deploy_trusted(&store, &who, 2, &without_approvals(Approval::NotRequired)).unwrap();
}

#[test]
fn a_members_retry_into_production_ships_unasked_when_cloud_requires_nothing() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let member = Trusted {
        running: nothing_else_runs(),
        ..without_approvals(Approval::NotRequired)
    };
    let retried = retry_as(&store, &who, (3, 2), &member).unwrap();
    assert_eq!(retried.status, DeploymentStatus::Queued);
}

fn cannot_destroy(approval: Approval) -> Trusted {
    Trusted {
        running: Some(RunningObservation::default()),
        permissions: without_approvals(approval.clone()).permissions.map(|held| {
            held.into_iter()
                .filter(|p| *p != Permission::ChangesDestroy)
                .collect()
        }),
        ..without_approvals(approval)
    }
}

/// Retry `source` as `id` under `trusted`, confirming no rollback.
fn retry_as(
    store: &ConfigStore,
    who: &Actor,
    (n, source): (u8, u8),
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Retry(Retry {
            id: id(n),
            deployment: id(source),
            rolls_back: None,
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        trusted,
    )
}

#[test]
fn an_agents_retry_whose_revision_removes_a_domain_names_it() {
    let (store, who) = shop();
    add_web_domain(&store, &who, "app.example.com");
    apply_both(&store, &who, 1);
    remove_domain(&store, &who, "app.example.com");
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let refused = retry_as(&store, &who, (3, 2), &agent()).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required", "{refused:?}");
    assert_eq!(
        effects(&refused),
        [("removes_domain".to_owned(), "app.example.com".to_owned())]
    );
}

fn agent() -> Trusted {
    admin(Approval::Required, Asks::EveryDeploy)
}

/// Add domain `hostname` to `web`, as staged.
fn add_web_domain(store: &ConfigStore, who: &Actor, hostname: &str) {
    store
        .write(
            who,
            &ployz_store::AddDomain {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                hostname: Some(ployz_store::Hostname::parse(hostname).unwrap()),
                prefix: None,
                port: None,
                login: None,
                only_add: false,
            },
        )
        .unwrap();
}

fn remove_domain(store: &ConfigStore, who: &Actor, hostname: &str) {
    store
        .write(
            who,
            &ployz_store::RemoveDomain {
                environment: EnvironmentRef::default(),
                domain: hostname.into(),
            },
        )
        .unwrap();
}

/// Admit Deployment `n` of every Service, then lose track of it after preparing.
fn lose_track(store: &ConfigStore, who: &Actor, n: u8) {
    deploy_as(store, who, n, Approval::NotRequired).unwrap();
    let a = runner("runner-a");
    store.claim(&id(n), &a).unwrap();
    store
        .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store.record(&id(n), &a, RunEvidence::Abandoned).unwrap();
}

#[test]
fn an_agents_retry_replaying_a_teardown_names_what_it_removes() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let refused = retry_as(&store, &who, (3, 2), &agent()).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required", "{refused:?}");
    assert_eq!(effects(&refused), removes(&["web"]));
}

#[test]
fn a_deploy_token_cannot_redeploy_a_cancelled_teardown() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let refused =
        retry_as(&store, &who, (3, 2), &cannot_destroy(Approval::NotRequired)).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
}

#[test]
fn a_deploy_token_ships_another_service_while_a_saved_removal_waits() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    save(&store, &who);
    deploy_choosing(
        &store,
        &who,
        2,
        &cannot_destroy(Approval::NotRequired),
        |deploy| {
            deploy.services = vec![ServiceName::parse("api").unwrap()];
        },
    )
    .unwrap();
}

#[test]
fn a_deploy_tokens_named_deploy_of_a_saved_change_that_destroys_is_refused() {
    let (store, who) = shop();
    add_web_domain(&store, &who, "app.example.com");
    apply_both(&store, &who, 1);
    remove_domain(&store, &who, "app.example.com");
    save(&store, &who);
    let named = |n, service: &str| {
        deploy_choosing(
            &store,
            &who,
            n,
            &cannot_destroy(Approval::NotRequired),
            |deploy| {
                deploy.services = vec![ServiceName::parse(service).unwrap()];
            },
        )
    };
    let refused = named(2, "web").unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    named(2, "api").unwrap();
}

#[test]
fn a_deploy_tokens_named_deploy_is_refused_when_a_service_it_references_destroys() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::AddDomain {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
                hostname: Some(ployz_store::Hostname::parse("api.example.com").unwrap()),
                prefix: None,
                port: None,
                login: None,
                only_add: false,
            },
        )
        .unwrap();
    set(
        &store,
        &who,
        "web.env.API",
        json!("${{ api.PLOYZ_PRIVATE_DOMAIN }}"),
    );
    apply_both(&store, &who, 1);
    remove_domain(&store, &who, "api.example.com");
    save(&store, &who);
    let refused = deploy_choosing(
        &store,
        &who,
        2,
        &cannot_destroy(Approval::NotRequired),
        |deploy| {
            deploy.services = vec![ServiceName::parse("web").unwrap()];
        },
    )
    .unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
}

#[test]
fn an_agent_allowed_to_deploy_asks_before_shipping_a_saved_removal() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    save(&store, &who);
    let refused =
        deploy_trusted(&store, &who, 2, &admin(Approval::Required, Asks::Destroys)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required", "{refused:?}");
    assert_eq!(effects(&refused), removes(&["web"]));
}

#[test]
fn an_agent_allowed_to_deploy_asks_before_redeploying_a_cancelled_teardown() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let refused = retry_as(
        &store,
        &who,
        (3, 2),
        &admin(Approval::Required, Asks::Destroys),
    )
    .unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required", "{refused:?}");
    assert_eq!(effects(&refused), removes(&["web"]));
}

#[test]
fn a_deploy_token_cannot_ship_a_saved_removal() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    save(&store, &who);
    let refused =
        deploy_trusted(&store, &who, 2, &cannot_destroy(Approval::NotRequired)).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
}

#[test]
fn a_deploy_tokens_redeploy_refused_for_an_unseen_prune_names_a_way_out_redeploy_has() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    set_replicas(&store, &who, "api", 2);
    deploy_as(&store, &who, 2, Approval::NotRequired).unwrap();
    cancel(&store, &who, 2).unwrap();
    let token = |running| Trusted {
        running,
        ..deploy_token()
    };
    let unseen = retry_as(&store, &who, (3, 2), &token(None)).unwrap_err();
    assert_eq!(unseen.code.as_str(), "forbidden", "{unseen:?}");
    assert!(!unseen.message.contains("--no-prune"), "{}", unseen.message);
    assert!(
        unseen.message.ends_with(
            "Redeploy #2 once every server answers, or have an owner or admin redeploy it."
        ),
        "{}",
        unseen.message
    );
    assert_eq!(unseen.details.get("next"), None);
    let named = retry_as(
        &store,
        &who,
        (3, 2),
        &token(running(&["web", "api", "extra2"])),
    )
    .unwrap_err();
    assert!(
        named.message.contains("this redeploy removes extra2"),
        "{}",
        named.message
    );
    assert!(
        named
            .message
            .ends_with("Have an owner or admin redeploy #2."),
        "{}",
        named.message
    );
}

/// History's (live, failed) marks.
fn marks(store: &ConfigStore, who: &Actor) -> (Option<Revision>, Option<Revision>) {
    let view = store
        .read(who, &ployz_store::HistoryQuery::default())
        .unwrap();
    (view.live, view.failed)
}

fn save(store: &ConfigStore, who: &Actor) -> Revision {
    store
        .write_trusted(
            who,
            &ployz_store::Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
            &Trusted::default(),
        )
        .unwrap()
        .saved
        .unwrap()
}

#[test]
fn history_keeps_a_legacy_applied_revision_live_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    let saved = save(&store, &who);
    apply_both(&store, &who, 1);
    // Recreate the document an older Store wrote, before it tracked switches.
    backend::execute(
        &url,
        r#"UPDATE config_deployment SET run = replace(run, '"tracks_live":true,', '')"#,
    );
    assert_eq!(summary(&store, &who, 1).live_at, None);
    assert_eq!(marks(&store, &who).0, Some(saved));
}

#[test]
fn history_keeps_the_previous_switch_when_a_current_deploy_applies_beside_a_wait() {
    let (store, who) = shop();
    apply_both_with_switch(&store, &who, 1, Some(1));
    let first = summary(&store, &who, 1).saved;
    set_replicas(&store, &who, "api", 2);
    let second = admit(&store, &who, 2, &[], None).unwrap().saved;
    assert_ne!(first, second);
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Prepared(preview_with_waiting(&["api"], "web")),
        )
        .unwrap();
    let applied = store.record(&id(2), &a, succeeded(&["api"])).unwrap();
    assert_eq!(applied.status, DeploymentStatus::Applied);
    assert!(!applied.all_waiting);
    assert_eq!(applied.live_at, None);
    assert_eq!(marks(&store, &who).0, Some(first));
}

#[test]
fn history_marks_the_routed_revision_live_and_a_newest_one_that_failed() {
    let (store, who) = shop();
    let first = save(&store, &who);
    assert_eq!(marks(&store, &who), (None, None), "saved, never deployed");

    apply_both_with_switch(&store, &who, 1, Some(1));
    assert_eq!(marks(&store, &who), (Some(first), None));

    set_replicas(&store, &who, "web", 3);
    let second = admit(&store, &who, 2, &[], None).unwrap().saved;
    fail_api(&store, 2);
    assert_eq!(
        marks(&store, &who),
        (Some(first), Some(second)),
        "the Servers still run the version before the failed one"
    );

    retry(&store, &who, 3, 2).unwrap();
    assert_eq!(
        marks(&store, &who),
        (Some(first), None),
        "a later run of the failed version clears Failed"
    );
    let a = runner("runner-a");
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(3), &a, RunEvidence::Finishing { live_at: Some(2) })
        .unwrap();
    store
        .record(&id(3), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(marks(&store, &who), (Some(second), None));

    set_replicas(&store, &who, "web", 4);
    let third = save(&store, &who);
    assert_ne!(third, second);
    assert_eq!(
        marks(&store, &who),
        (Some(second), None),
        "a newer version not deployed yet has no mark"
    );
}

#[test]
fn a_superseded_retry_of_the_failed_version_clears_failed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    fail_api(&store, 1);
    set_replicas(&store, &who, "web", 3);
    let second = admit(&store, &who, 2, &[], None).unwrap().saved;
    fail_api(&store, 2);
    assert_eq!(marks(&store, &who).1, Some(second));

    retry(&store, &who, 3, 2).unwrap();
    retry(&store, &who, 4, 1).unwrap();
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Superseded);
    assert_eq!(
        marks(&store, &who).1,
        None,
        "the newest version's latest attempt was superseded, not failed"
    );
}

#[test]
fn verifier_partial_retry_keeps_successfully_applied_service_upload() {
    let (store, who) = shop();
    for name in ["web", "api"] {
        store
            .write(
                &who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Unset {
                        path: SettingPath::parse(&format!("{name}.image")).unwrap(),
                    }],
                },
            )
            .unwrap();
    }
    let a = runner("cli-a");
    for (n, digest) in [(1, 'a'), (2, 'b')] {
        deploy_sent(&store, &who, n, Some(digest));
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    }
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(3),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed",
                    "completed": [operation("web")],
                    "failed": {"type": "operation", "operation": operation("api"), "error": {
                        "type": "machine", "action": "RemoveContainer",
                        "error": {"code": "internal", "message": "disk failure", "details": {}}
                    }},
                    "unexecuted": []
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Failed);
    assert!(nodes(&store, &who, 3).contains(&("web".to_owned(), NodeStatus::Deployed)));
    assert_eq!(
        kept_of(&store, &who, &[1, 2, 3]),
        [false, true, true],
        "web runs a, so its newest copy stays"
    );
    admit(&store, &who, 4, &["web"], None).unwrap();
    assert_eq!(
        store.claim(&id(4), &a).unwrap().uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            Some(digested('a').digest)
        )])
    );
}

#[test]
fn verifier_superseding_a_queued_retry_keeps_latest_sent_upload() {
    let (store, who) = uploaded_app();
    deploy_sent(&store, &who, 1, Some('a'));
    fail(&store, 1);
    deploy_sent(&store, &who, 2, Some('b'));
    fail(&store, 2);
    deploy_sent(&store, &who, 3, Some('a'));
    fail(&store, 3);
    assert_eq!(kept_of(&store, &who, &[2, 3]), [false, true]);
    retry(&store, &who, 4, 2).unwrap();
    let next = deploy_sent(&store, &who, 5, None);
    assert_eq!(status(&store, &who, 4), DeploymentStatus::Superseded);
    assert_eq!(next.upload, Some(digested('a')));
}

#[test]
fn a_deploy_admitted_behind_a_running_retry_builds_from_the_retried_upload() {
    let (store, who) = shop();
    for name in ["web", "api"] {
        store
            .write(
                &who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Unset {
                        path: SettingPath::parse(&format!("{name}.image")).unwrap(),
                    }],
                },
            )
            .unwrap();
    }
    let a = runner("cli-a");
    for (n, digest) in [(1, 'a'), (2, 'b')] {
        deploy_sent(&store, &who, n, Some(digest));
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    }
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &a).unwrap();
    admit(&store, &who, 4, &["web"], None).unwrap();
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Running);
    assert_eq!(
        kept_of(&store, &who, &[1, 2, 3]),
        [false, true, true],
        "web runs b until the retry lands"
    );
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(3), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(
        store.claim(&id(4), &a).unwrap().uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            Some(digested('a').digest)
        )])
    );
}

/// `web` and `api` without a source, each deployed from `a` then from `b`.
fn uploaded_twice(store: &ConfigStore, who: &Actor) {
    for name in ["web", "api"] {
        store
            .write(
                who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Unset {
                        path: SettingPath::parse(&format!("{name}.image")).unwrap(),
                    }],
                },
            )
            .unwrap();
    }
    let a = runner("cli-a");
    for (n, digest) in [(1, 'a'), (2, 'b')] {
        deploy_sent(store, who, n, Some(digest));
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    }
}

/// Deployment `n`, claimed, applies `completed` and fails on `failed`.
fn partly(store: &ConfigStore, n: u8, completed: &str, failed: &str) {
    let a = runner("cli-a");
    store
        .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(n),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed",
                    "completed": [operation(completed)],
                    "failed": {"type": "operation", "operation": operation(failed), "error": {
                        "type": "machine", "action": "RemoveContainer",
                        "error": {"code": "internal", "message": "disk failure", "details": {}}
                    }},
                    "unexecuted": []
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
}

#[test]
fn verifier_a_running_retry_that_fails_a_service_leaves_its_queued_deploy_on_its_confirmed_upload()
{
    let (store, who) = shop();
    uploaded_twice(&store, &who);
    let a = runner("cli-a");
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &a).unwrap();
    admit(&store, &who, 4, &["web"], None).unwrap();
    partly(&store, 3, "api", "web");
    assert!(nodes(&store, &who, 3).contains(&("web".to_owned(), NodeStatus::Failed)));
    let claimed = store.claim(&id(4), &a).unwrap();
    assert_eq!(
        claimed.uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            Some(digested('b').digest)
        )])
    );
    assert_eq!(claimed.deployment.upload, Some(digested('b')));
    assert_eq!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(4) })
            .unwrap()
            .deployment
            .upload,
        Some(digested('b')),
        "the Deployment shows the upload it runs"
    );
}

#[test]
fn a_running_retry_that_applies_a_service_moves_its_queued_deploy_onto_the_retried_upload() {
    let (store, who) = shop();
    uploaded_twice(&store, &who);
    let a = runner("cli-a");
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &a).unwrap();
    admit(&store, &who, 4, &["web"], None).unwrap();
    partly(&store, 3, "web", "api");
    let claimed = store.claim(&id(4), &a).unwrap();
    assert_eq!(
        claimed.uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            Some(digested('a').digest)
        )])
    );
    assert_eq!(claimed.deployment.upload, Some(digested('a')));
}

#[test]
fn a_cancelled_queued_deploy_no_longer_chooses_its_upload_as_it_starts() {
    let (store, who) = shop();
    uploaded_twice(&store, &who);
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &runner("cli-a")).unwrap();
    let queued = admit(&store, &who, 4, &["web"], None).unwrap();
    assert!(queued.chooses_upload_at_start);
    let cancelled = cancel(&store, &who, 4).unwrap();
    assert!(
        !cancelled.chooses_upload_at_start,
        "a Deployment that will never start chooses nothing as it starts"
    );
    assert_eq!(
        cancelled,
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(4) })
            .unwrap()
            .deployment,
        "the cancel answers what a later read shows"
    );
}

#[test]
fn a_claimed_deployment_reads_preparing_until_its_runner_records_a_deploy_preview() {
    let (store, who) = shop();
    let queued = admit(&store, &who, 1, &[], None).unwrap();
    assert!(!queued.preparing, "a queued Deployment has not started");
    let a = runner("runner-a");
    let read = |store: &ConfigStore| {
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
            .unwrap()
            .deployment
    };
    let claimed = store.claim(&id(1), &a).unwrap();
    assert!(claimed.deployment.preparing);
    assert!(
        read(&store).preparing,
        "a read shows what the claim answered"
    );
    assert!(
        store.claim(&id(1), &a).unwrap().deployment.preparing,
        "renewing the claim before the preview still prepares"
    );
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    let running = read(&store);
    assert_eq!(running.status, DeploymentStatus::Running);
    assert!(
        !running.preparing,
        "a recorded Deploy Preview ends preparation"
    );
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert!(!read(&store).preparing);
}

#[test]
fn cloud_keeps_every_upload_a_queued_deploy_may_start_from_until_it_ends() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse("web.image").unwrap(),
                }],
            },
        )
        .unwrap();
    let a = runner("cli-a");
    let only_web = |n: u8, upload: Option<char>| {
        store
            .write_trusted(
                &who,
                &Admit::Deploy(Deploy {
                    id: id(n),
                    environment: EnvironmentRef::default(),
                    services: vec![ServiceName::parse("web").unwrap()],
                    version: None,
                    upload: upload.map(digested).map(Box::new),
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
            .unwrap()
    };
    for (n, digest) in [(1, 'a'), (2, 'b')] {
        only_web(n, Some(digest));
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web"])))
            .unwrap();
        store.record(&id(n), &a, succeeded(&["web"])).unwrap();
    }
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &a).unwrap();
    only_web(4, None);
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.image").unwrap(),
                    value: json!("nginx:1"),
                }],
            },
        )
        .unwrap();
    save(&store, &who);
    store
        .record(&id(3), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    assert_eq!(
        kept_of(&store, &who, &[1, 2]),
        [true, true],
        "#4 starts from b now, and a while it may still change"
    );
    assert_eq!(
        store.claim(&id(4), &a).unwrap().deployment.upload,
        Some(digested('b'))
    );
    store
        .record(&id(4), &a, RunEvidence::NotExecuted("stopped".into()))
        .unwrap();
    assert_eq!(
        kept_of(&store, &who, &[1, 2]),
        [false, true],
        "once #4 ended, only a reapply of what web runs builds from b"
    );
}

#[test]
fn verifier_a_failed_upload_keeps_the_upload_a_partial_retry_applied() {
    let (store, who) = shop();
    uploaded_twice(&store, &who);
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &runner("cli-a")).unwrap();
    partly(&store, 3, "web", "api");
    store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id(4),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("web").unwrap()],
                version: None,
                upload: Some(Box::new(digested('c'))),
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
    fail(&store, 4);
    assert_eq!(
        kept_of(&store, &who, &[1, 2, 4]),
        [true, true, true],
        "web still runs a, api b, and c is web's latest sent"
    );
}

#[test]
fn verifier_a_successful_no_op_retry_keeps_the_service_on_the_retried_upload() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse("web.image").unwrap(),
                }],
            },
        )
        .unwrap();
    let a = runner("cli-a");
    let only_web = |n: u8, upload: Option<char>| {
        store
            .write_trusted(
                &who,
                &Admit::Deploy(Deploy {
                    id: id(n),
                    environment: EnvironmentRef::default(),
                    services: vec![ServiceName::parse("web").unwrap()],
                    version: None,
                    upload: upload.map(digested).map(Box::new),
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
    };
    only_web(1, Some('b'));
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store.record(&id(1), &a, succeeded(&["web"])).unwrap();
    only_web(2, Some('c'));
    fail(&store, 2);
    retry(&store, &who, 3, 1).unwrap();
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&[])))
        .unwrap();
    store.record(&id(3), &a, succeeded(&[])).unwrap();
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Applied);
    assert!(nodes(&store, &who, 3).contains(&("web".to_owned(), NodeStatus::Unchanged)));
    only_web(4, None);
    assert_eq!(
        store.claim(&id(4), &a).unwrap().uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            Some(digested('b').digest)
        )])
    );
}

#[test]
fn verifier_failed_retry_of_a_pre_0022_upload_does_not_replace_current_upload() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("app").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    deploy_sent(&store, &who, 1, Some('b'));
    fail(&store, 1);
    backend::execute(&url, "UPDATE config_deployment SET service_uploads = NULL");
    deploy_sent(&store, &who, 2, Some('a'));
    fail(&store, 2);
    assert_eq!(kept_of(&store, &who, &[1, 2]), [false, true]);
    retry(&store, &who, 3, 1).unwrap();
    fail(&store, 3);
    assert_eq!(
        deploy_sent(&store, &who, 4, None).upload,
        Some(digested('a'))
    );
}

fn admin(approval: Approval, asks: Asks) -> Trusted {
    Trusted {
        approval,
        asks,
        permissions: Some(Permission::ALL.iter().copied().collect()),
        running: nothing_else_runs(),
        ..Trusted::default()
    }
}

fn member(approval: Approval, asks: Asks) -> Trusted {
    Trusted {
        asks,
        running: nothing_else_runs(),
        ..without_approvals(approval)
    }
}

/// `trusted` for the user Cloud authenticated as `user`, by their immutable id.
fn signed_in(user: &str, trusted: Trusted) -> Trusted {
    Trusted {
        user: Some(user.to_owned()),
        ..trusted
    }
}

fn as_person(who: &Actor, name: &str) -> Actor {
    Actor {
        principal: Some(Principal::parse(name).unwrap()),
        ..who.clone()
    }
}

/// [`shop`] with #1 running `web` and `api`, then #2 adding `cron`.
fn cron_added() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("cron").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    apply(&store, 2);
    (store, who)
}

#[test]
fn a_rollback_that_takes_a_service_off_asks_and_names_it() {
    let (store, who) = cron_added();
    let rollback = |trusted: &Trusted| {
        store.write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(3),
                deployment: id(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            trusted,
        )
    };
    for trusted in [
        admin(Approval::Required, Asks::Destroys),
        admin(Approval::Required, Asks::EveryDeploy),
        member(Approval::Required, Asks::Destroys),
        member(Approval::Required, Asks::EveryDeploy),
    ] {
        let refused = rollback(&trusted).unwrap_err();
        assert_eq!(refused.code.as_str(), "approval_required", "{trusted:?}");
        let removes: Vec<&str> = refused.details["effects"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|effect| effect["kind"] == "removes_service")
            .map(|effect| effect["name"].as_str().unwrap())
            .collect();
        assert_eq!(removes, ["cron"], "{trusted:?}");
    }
    let owner = admin(Approval::Required, Asks::Destroys);
    let refused = rollback(&owner).unwrap_err();
    let rolled = rollback(&Trusted {
        approval: approved(&refused),
        ..owner
    })
    .unwrap();
    assert_eq!(rolled.status, DeploymentStatus::Queued);
}

#[test]
fn a_retry_that_takes_nothing_off_still_asks_nothing() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    fail_api(&store, 1);
    let retried = store
        .write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(2),
                deployment: id(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &admin(Approval::Required, Asks::Destroys),
        )
        .unwrap();
    assert_eq!(retried.status, DeploymentStatus::Queued);
}

#[test]
fn a_member_cancels_someone_elses_deployment_unasked() {
    let (store, system) = shop();
    let (grace, linus) = (as_person(&system, "grace"), as_person(&system, "linus"));
    deploy_trusted(
        &store,
        &grace,
        1,
        &signed_in("u-grace", admin(Approval::NotRequired, Asks::Destroys)),
    )
    .unwrap();
    let cancelled = store
        .write_trusted(
            &linus,
            &Cancel { deployment: id(1) },
            &signed_in("u-linus", member(Approval::Required, Asks::Destroys)),
        )
        .unwrap();
    assert_eq!(cancelled.status, DeploymentStatus::Cancelled);
}

#[test]
fn a_rollback_asks_about_a_service_a_deployment_of_unknown_outcome_may_have_started() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("cron").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Prepared(preview(&["web", "api", "cron"])),
        )
        .unwrap();
    // Its runner loses track of it: cron may run, though nothing confirmed it.
    store.claim(&id(2), &a).unwrap_err();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Unknown);

    let refused = store
        .write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(3),
                deployment: id(1),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &admin(Approval::Required, Asks::Destroys),
        )
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    let removes: Vec<&str> = refused.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|effect| effect["kind"] == "removes_service")
        .map(|effect| effect["name"].as_str().unwrap())
        .collect();
    assert_eq!(removes, ["cron"]);
}

/// [`shop`] with #1 applying web and api, then #2 adding cron and starting on
/// the runner returned.
fn cron_started() -> (ConfigStore, Actor, RunnerId) {
    cron_started_in(backend::open())
}

fn cron_started_in(store: ConfigStore) -> (ConfigStore, Actor, RunnerId) {
    let (store, who) = shop_in(store);
    apply_both(&store, &who, 1);
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("cron").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Prepared(preview(&["web", "api", "cron"])),
        )
        .unwrap();
    (store, who, a)
}

/// [`cron_started`], then #2's runner lost track of it.
fn cron_lost() -> (ConfigStore, Actor) {
    let (store, who, a) = cron_started();
    store.claim(&id(2), &a).unwrap_err();
    (store, who)
}

/// What executing [`preview`] did when `done` completed, `failed` stopped it and
/// `unexecuted` never ran.
fn failed_at(done: &[&str], failed: &str, unexecuted: &[&str]) -> RunEvidence {
    RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "failed",
            "completed": done.iter().map(|service| operation(service)).collect::<Vec<_>>(),
            "failed": {"type": "operation", "operation": operation(failed), "error": {
                "type": "machine", "action": "CreateContainer",
                "error": {"code": "unavailable", "message": "connection lost", "details": {}}
            }},
            "unexecuted": unexecuted.iter().map(|service| operation(service)).collect::<Vec<_>>()
        }))),
        removed: Vec::new(),
    }
}

fn removes_service(refused: &RpcError) -> Vec<&str> {
    refused.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|effect| effect["kind"] == "removes_service")
        .map(|effect| effect["name"].as_str().unwrap())
        .collect()
}

fn rollback_to(
    store: &ConfigStore,
    who: &Actor,
    (n, to): (u8, u8),
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Retry(Retry {
            id: id(n),
            deployment: id(to),
            rolls_back: None,
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        &admin(Approval::Required, Asks::Destroys),
    )
}

#[test]
fn a_deploy_of_some_services_leaves_a_lost_deployments_service_in_doubt() {
    let (store, who) = cron_lost();
    // #3 deploys web alone: it settles nothing about cron.
    admit(&store, &who, 3, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store.record(&id(3), &a, succeeded(&["web"])).unwrap();
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Applied);

    let refused = rollback_to(&store, &who, (4, 1)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    let removes: Vec<&str> = refused.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|effect| effect["kind"] == "removes_service")
        .map(|effect| effect["name"].as_str().unwrap())
        .collect();
    assert_eq!(removes, ["cron"]);
}

/// [`preview`] of `planned`, where the planner left `waiting` blocked for want of a
/// writer.
fn preview_with_waiting(planned: &[&str], waiting: &str) -> DeployPreview {
    let mut preview = preview(planned);
    preview.blocked = serde_json::from_value(json!([{
        "service": waiting,
        "error": {
            "code": "conflict", "message": "Volume data has no writer",
            "details": {"reason": "no_writer"}
        }
    }]))
    .unwrap();
    preview
}

/// Run full Deployment `n` to its end: `planned` deploy and `waiting` is left waiting.
fn apply_with_waiting(store: &ConfigStore, n: u8, planned: &[&str], waiting: &str) {
    let b = runner("runner-b");
    store.claim(&id(n), &b).unwrap();
    store
        .record(
            &id(n),
            &b,
            RunEvidence::Prepared(preview_with_waiting(planned, waiting)),
        )
        .unwrap();
    store.record(&id(n), &b, succeeded(planned)).unwrap();
}

#[test]
fn a_full_deploy_that_leaves_a_lost_deployments_service_waiting_leaves_it_in_doubt() {
    let (store, who) = cron_lost();
    // #3 deploys every Service and leaves cron waiting: it never reached cron, so
    // what #2 may have started of it may still run.
    admit(&store, &who, 3, &[], None).unwrap();
    apply_with_waiting(&store, 3, &["web", "api"], "cron");
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Applied);

    let refused = rollback_to(&store, &who, (4, 1)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    assert_eq!(removes_service(&refused), ["cron"]);
}

#[test]
fn a_full_deploy_that_leaves_a_service_waiting_keeps_the_domain_an_unknown_deployment_may_hold() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    add_web_domain(&store, &who, "app.example.com");
    lose_track(&store, &who, 2);
    remove_domain(&store, &who, "app.example.com");
    // #3 ships the removal, deploys api and leaves web waiting: #2 may still have put
    // the domain on web, and nothing took it off.
    deploy_as(&store, &who, 3, Approval::NotRequired).unwrap();
    apply_with_waiting(&store, 3, &["api"], "web");
    assert_eq!(status(&store, &who, 3), DeploymentStatus::Applied);

    let refused = retry_as(&store, &who, (4, 3), &agent()).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required", "{refused:?}");
    assert_eq!(
        effects(&refused),
        [("removes_domain".to_owned(), "app.example.com".to_owned())]
    );
}

#[test]
fn rolling_back_to_a_deploy_of_some_services_leaves_the_others_running_unasked() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    admit(&store, &who, 2, &["web"], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store.record(&id(2), &a, succeeded(&["web"])).unwrap();
    apply_both(&store, &who, 3);

    // Back to #2 ships web alone; api keeps running.
    let rolled = rollback_to(&store, &who, (4, 2)).unwrap();
    assert_eq!(rolled.status, DeploymentStatus::Queued);
}

#[test]
fn a_deploy_queued_behind_one_that_is_later_lost_asks_about_its_services_when_admitted() {
    // A plain retry asks only what its source's review asked, so that review has
    // to have counted a Deployment that was running then and is lost by the retry.
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("cron").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .write(
            &who,
            &RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("cron").unwrap(),
            },
        )
        .unwrap();

    let refused =
        deploy_trusted(&store, &who, 3, &admin(Approval::Required, Asks::Destroys)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    let removes: Vec<&str> = refused.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|effect| effect["kind"] == "removes_service")
        .map(|effect| effect["name"].as_str().unwrap())
        .collect();
    assert_eq!(removes, ["cron"]);
}

#[test]
fn a_rollback_asks_about_a_service_a_failed_deployment_may_have_left_running() {
    let (store, who, a) = cron_started();
    // Creating cron's Container didn't finish, so Applied State lacks it; its
    // Container may still run.
    store
        .record(&id(2), &a, failed_at(&["web", "api"], "cron", &[]))
        .unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Failed);
    assert!(nodes(&store, &who, 2).contains(&("cron".to_owned(), NodeStatus::Failed)));

    let refused = rollback_to(&store, &who, (3, 1)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    assert_eq!(removes_service(&refused), ["cron"]);
}

#[test]
fn a_rollback_asks_about_a_service_whose_outcome_a_failed_deployment_lost() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who, a) = cron_started_in(ConfigStore::open(&url, backend::key()).unwrap());
    store
        .record(&id(2), &a, failed_at(&["web"], "api", &["cron"]))
        .unwrap();
    // Its runner was lost before recording what became of cron.
    rewrite_run(&url, 2, |run| {
        run["nodes"]["00000000-0000-4000-8000-000000000005"] = json!("unknown");
    });
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Failed);
    assert!(nodes(&store, &who, 2).contains(&("cron".to_owned(), NodeStatus::Unknown)));

    let refused = rollback_to(&store, &who, (3, 1)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    assert_eq!(removes_service(&refused), ["cron"]);
}

#[test]
fn a_rollback_asks_about_a_service_a_cancelled_deployment_started_but_reported_unexecuted() {
    let (store, who, a) = cron_started();
    // api's and cron's Containers wait for health side by side when #2 is cancelled
    // and the Machine stops answering, so neither is cleaned up.
    let cancelled = json!({"type": "failed", "error": {"type": "cancelled"}});
    let mut tracker = RowTracker::default();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Progress(tracker.changes(&progress(&[
                ("web", "alpha", json!({"type": "completed"})),
                ("api", "alpha", waiting(0)),
                ("cron", "alpha", waiting(0)),
            ]))),
        )
        .unwrap();
    cancel(&store, &who, 2).unwrap();
    // The runner names api's cancel and reports cron's operation as unexecuted.
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Executed {
                progress: tracker.changes(&progress(&[
                    ("web", "alpha", json!({"type": "completed"})),
                    ("api", "alpha", cancelled.clone()),
                    ("cron", "alpha", cancelled),
                ])),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [operation("web")],
                    "failed": {"type": "operation", "operation": operation("api"), "error": {"type": "cancelled"}},
                    "unexecuted": [operation("cron")]
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Cancelled);
    assert!(nodes(&store, &who, 2).contains(&("cron".to_owned(), NodeStatus::NotAttempted)));

    let refused = rollback_to(&store, &who, (3, 1)).unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required");
    assert_eq!(removes_service(&refused), ["cron"]);
}

#[test]
fn a_rollback_leaves_alone_a_service_a_failed_deployment_never_attempted() {
    let (store, who, a) = cron_started();
    // #2 stopped at api, before cron: nothing of cron runs.
    store
        .record(&id(2), &a, failed_at(&["web"], "api", &["cron"]))
        .unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Failed);
    assert!(nodes(&store, &who, 2).contains(&("cron".to_owned(), NodeStatus::NotAttempted)));

    let rolled = rollback_to(&store, &who, (3, 1)).unwrap();
    assert_eq!(rolled.status, DeploymentStatus::Queued);
}

#[test]
fn a_deploy_tokens_rollback_that_destroys_names_what_and_who_can() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("extra").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Prepared(preview(&["web", "api", "extra"])),
        )
        .unwrap();
    store
        .record(&id(2), &a, succeeded(&["web", "api", "extra"]))
        .unwrap();
    let token = Trusted {
        running: running(&["web", "api", "extra"]),
        ..cannot_destroy(Approval::NotRequired)
    };
    let refused = retry_as(&store, &who, (3, 1), &token).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert_eq!(
        refused.message,
        "You can't destroy anything here, and rolling back to #1 would remove Service extra. \
         Have a member, owner or admin redeploy #1."
    );
}

#[test]
fn a_deploy_tokens_destroying_deploy_names_any_member() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    remove_web(&store, &who);
    let token = Trusted {
        approval: Approval::Required,
        running: running(&["web", "api"]),
        permissions: deploy_token().permissions.map(|held| {
            held.into_iter()
                .filter(|p| *p != Permission::EnvironmentsApprovals)
                .collect()
        }),
        ..deploy_token()
    };
    let refused = deploy_trusted(&store, &who, 2, &token).unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert_eq!(
        refused.message,
        "You can't destroy anything here, and this deploy would remove Service web. \
         Have a member, owner or admin deploy it."
    );
}

#[test]
fn a_deploy_plan_lowers_exactly_what_its_runner_is_handed() {
    let (store, who) = shop();
    let plan = store
        .read(
            &who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                target: true,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap();
    store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id(1),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: Some(plan.version.clone()),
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
    let claimed = store.claim(&id(1), &runner("runner-a")).unwrap();
    // The plan lowered exactly what the runner is handed to run.
    assert_eq!(plan.target, Some(claimed.intent.target));
}

fn retry_of(
    store: &ConfigStore,
    who: &Actor,
    (n, source): (u8, u8),
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Retry(Retry {
            id: id(n),
            deployment: id(source),
            rolls_back: None,
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        &Trusted::default(),
    )
}

fn redeploy_plan(store: &ConfigStore, who: &Actor, source: u8) -> ployz_store::PlanView {
    store
        .read(
            who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                target: true,
                deployment: Some(id(source)),
                at: Default::default(),
            },
        )
        .unwrap()
}

#[test]
fn a_redeploy_plan_lowers_what_its_runner_is_handed_whatever_was_saved_since() {
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    // Saved since: a Deploy now would ship three replicas of web, a redeploy of #1 one.
    set_replicas(&store, &who, "web", 3);
    let now = store
        .read(
            &who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                target: true,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap();
    let plan = redeploy_plan(&store, &who, 1);
    assert_ne!(plan.target, now.target);
    assert!(plan.changes.is_empty());
    retry_of(&store, &who, (2, 1)).unwrap();
    let claimed = store.claim(&id(2), &a).unwrap();
    // The plan lowered exactly what the redeploy's runner is handed to run.
    assert_eq!(plan.target, Some(claimed.intent.target));
}

#[test]
fn a_rollback_plan_lowers_what_its_runner_is_handed() {
    let (store, who) = shop();
    let a = runner("runner-a");
    let ran = |n: u8| {
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    };
    admit(&store, &who, 1, &[], None).unwrap();
    ran(1);
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    ran(2);
    let plan = redeploy_plan(&store, &who, 1);
    store
        .write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(3),
                deployment: id(1),
                rolls_back: Some(vec![2]),
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &Trusted::default(),
        )
        .unwrap();
    let claimed = store.claim(&id(3), &a).unwrap();
    assert_eq!(plan.target, Some(claimed.intent.target));
}

#[test]
fn a_redeploy_plan_names_no_services_and_only_a_deployment_of_its_environment() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let plan = |services: Vec<ServiceName>, source: u8| {
        store.read(
            &who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services,
                target: true,
                deployment: Some(id(source)),
                at: Default::default(),
            },
        )
    };
    assert_eq!(
        code(plan(vec![ServiceName::parse("web").unwrap()], 1)),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(code(plan(Vec::new(), 9)), RpcErrorCode::NotFound);
}

#[test]
fn a_plan_lowers_its_target_only_when_asked() {
    let (store, who) = shop();
    let plan = store
        .read(
            &who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                target: false,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap();
    assert_eq!(plan.target, None);
    assert!(
        !serde_json::to_value(&plan)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("target")
    );
}

#[test]
fn a_narrowed_plan_lowers_only_the_services_it_ships() {
    let (store, who) = shop();
    let names = |services: Vec<ServiceName>| {
        let plan = store
            .read(
                &who,
                &PlanQuery {
                    reapply: Vec::new(),
                    environment: EnvironmentRef::default(),
                    services,
                    target: true,
                    deployment: None,
                    at: Default::default(),
                },
            )
            .unwrap();
        let mut names: Vec<String> = plan
            .target
            .unwrap()
            .into_iter()
            .map(|spec| spec.name.to_string())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(Vec::new()), ["api", "web"]);
    assert_eq!(names(vec![ServiceName::parse("web").unwrap()]), ["web"]);
}

/// Reapply `app` as Applied State has it, as a Deployment numbered `n`.
fn reapply_app(store: &ConfigStore, who: &Actor, n: u8) -> DeploymentSummary {
    store
        .write_trusted(
            who,
            &Admit::Reapply(ployz_store::Reapply {
                versions: Vec::new(),
                id: id(n),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("app").unwrap()],
                message: None,
            }),
            &Trusted::default(),
        )
        .unwrap()
}

#[test]
fn a_reapply_builds_the_upload_a_service_runs_not_one_that_never_ran() {
    let (store, who) = uploaded_app();
    let a = runner("cli-a");
    deploy_sent(&store, &who, 1, Some('a'));
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["app"])))
        .unwrap();
    store.record(&id(1), &a, succeeded(&["app"])).unwrap();
    deploy_sent(&store, &who, 2, Some('b'));
    fail(&store, 2);

    let reapplied = reapply_app(&store, &who, 3);
    assert_eq!(reapplied.upload, Some(digested('a')));
    let claimed = store.claim(&id(3), &a).unwrap();
    assert_eq!(
        claimed.uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("app").unwrap(),
            Some(digested('a').digest)
        )])
    );
}

#[test]
fn an_undeployed_image_keeps_the_upload_a_reapply_builds() {
    let (store, who) = uploaded_app();
    let a = runner("cli-a");
    deploy_sent(&store, &who, 1, Some('a'));
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["app"])))
        .unwrap();
    store.record(&id(1), &a, succeeded(&["app"])).unwrap();
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("app.image").unwrap(),
                    value: json!("nginx:1"),
                }],
            },
        )
        .unwrap();
    save(&store, &who);

    assert_eq!(kept_of(&store, &who, &[1]), [true]);
    assert_eq!(reapply_app(&store, &who, 2).upload, Some(digested('a')));
    let claimed = store.claim(&id(2), &a).unwrap();
    assert_eq!(
        claimed.uploads,
        std::collections::BTreeMap::from([(
            ServiceName::parse("app").unwrap(),
            Some(digested('a').digest)
        )])
    );
}

#[test]
fn a_deploy_without_an_upload_builds_the_upload_a_service_runs_not_one_that_never_ran() {
    let (store, who) = uploaded_app();
    let a = runner("cli-a");
    deploy_sent(&store, &who, 1, Some('a'));
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["app"])))
        .unwrap();
    store.record(&id(1), &a, succeeded(&["app"])).unwrap();
    deploy_sent(&store, &who, 2, Some('b'));
    fail(&store, 2);

    assert_eq!(
        deploy_sent(&store, &who, 3, None).upload,
        Some(digested('a'))
    );
    let claimed = store.claim(&id(3), &a).unwrap();
    assert_eq!(claimed.deployment.upload, Some(digested('a')));
}

#[test]
fn a_deploy_that_supersedes_a_queued_upload_builds_what_the_service_runs() {
    let (store, who) = uploaded_app();
    let a = runner("cli-a");
    deploy_sent(&store, &who, 1, Some('a'));
    store.claim(&id(1), &a).unwrap();
    deploy_sent(&store, &who, 2, Some('b'));
    let next = deploy_sent(&store, &who, 3, None);
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Superseded);
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["app"])))
        .unwrap();
    store.record(&id(1), &a, succeeded(&["app"])).unwrap();
    let claimed = store.claim(&id(3), &a).unwrap();
    assert_eq!(next.upload, claimed.deployment.upload);
    assert_eq!(claimed.deployment.upload, Some(digested('a')));
}

#[test]
fn a_reapply_builds_what_a_service_runs_past_an_upload_a_deploy_of_other_services_superseded() {
    let (store, who) = shop();
    let a = runner("cli-a");
    for name in ["web", "api"] {
        store
            .write(
                &who,
                &Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Unset {
                        path: SettingPath::parse(&format!("{name}.image")).unwrap(),
                    }],
                },
            )
            .unwrap();
    }
    deploy_sent(&store, &who, 1, Some('a'));
    store.claim(&id(1), &a).unwrap();
    deploy_sent(&store, &who, 2, Some('b'));
    admit(&store, &who, 3, &["web"], None).unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Superseded);
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    store.claim(&id(3), &a).unwrap();
    store
        .record(&id(3), &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store.record(&id(3), &a, succeeded(&["web"])).unwrap();
    let reapplied = store
        .write_trusted(
            &who,
            &Admit::Reapply(ployz_store::Reapply {
                versions: Vec::new(),
                id: id(4),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("api").unwrap()],
                message: None,
            }),
            &Trusted::default(),
        )
        .unwrap();
    assert_eq!(reapplied.upload, Some(digested('a')));
    assert_eq!(
        store.claim(&id(4), &a).unwrap().deployment.upload,
        Some(digested('a'))
    );
}

#[test]
fn cloud_keeps_the_upload_a_deploy_chooses_from_a_superseded_one() {
    let (store, who) = uploaded_app();
    let a = runner("cli-a");
    deploy_sent(&store, &who, 1, Some('a'));
    store.claim(&id(1), &a).unwrap();
    deploy_sent(&store, &who, 2, Some('b'));
    deploy_sent(&store, &who, 3, Some('c'));
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["app"])))
        .unwrap();
    store.record(&id(1), &a, succeeded(&["app"])).unwrap();
    fail(&store, 3);
    let held = kept_of(&store, &who, &[1, 2, 3]);
    let chosen = deploy_sent(&store, &who, 4, None).upload.unwrap();
    let at = ['a', 'b', 'c']
        .iter()
        .position(|digest| digested(*digest) == chosen)
        .unwrap();
    assert!(held[at], "{chosen:?} chosen but released: {held:?}");
}

/// What a refused claim answers: its code, its words and the Deployment it names.
fn refusal(error: &RpcError, deployment: u8, message: &str) {
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert_eq!(error.message, message, "{error:?}");
    assert_eq!(error.details, json!({ "deployment": id(deployment) }));
}

#[test]
fn a_refused_claim_says_why_and_leaves_the_deployment_as_its_refusal_recorded() {
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    admit(&store, &who, 2, &[], None).unwrap();

    // A newer Deployment replaced #1 before it started: nothing about it changes.
    refusal(
        &store.claim(&id(1), &a).unwrap_err(),
        1,
        "A newer Deployment replaced this one before it started",
    );
    assert_eq!(status(&store, &who, 1), DeploymentStatus::Superseded);

    // Another runner holds #2: it stays Running for its own.
    store.claim(&id(2), &a).unwrap();
    refusal(
        &store.claim(&id(2), &runner("runner-b")).unwrap_err(),
        2,
        "Another runner owns this Deployment",
    );
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Running);

    // Its own runner comes back after preparing it: what ran is unknown, and what the
    // refusal recorded stays.
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    refusal(
        &store.claim(&id(2), &a).unwrap_err(),
        2,
        "This Deployment's runner lost track of it after preparing it, so what ran is \
         unknown. Start a new Deployment",
    );
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Unknown);

    // An ended one is over for every runner.
    refusal(
        &store.claim(&id(2), &a).unwrap_err(),
        2,
        "This Deployment already ended",
    );
    refusal(
        &store.claim(&id(2), &runner("runner-b")).unwrap_err(),
        2,
        "This Deployment already ended",
    );
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Unknown);
}

#[test]
fn a_plan_names_the_region_each_service_it_ships_runs_in_next_and_any_server_once_it_leaves_one() {
    let (store, who) = shop();
    let stage = |change: Change| {
        let edit = Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes: vec![change],
        };
        store.write(&who, &edit).unwrap();
    };
    let regions = || {
        store
            .read(&who, &PlanQuery::default())
            .unwrap()
            .regions
            .into_iter()
            .map(|(service, region)| (service.to_string(), region.map(|region| region.to_string())))
            .collect::<Vec<_>>()
    };
    let fsn = || Some("fsn".to_owned());

    stage(Change::Set {
        path: SettingPath::REGION,
        value: json!("fsn"),
    });
    assert_eq!(
        regions(),
        [("api".to_owned(), fsn()), ("web".to_owned(), fsn())]
    );

    let deploy = |n: u8| {
        admit(&store, &who, n, &[], None).unwrap();
        let a = runner("runner-a");
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    };
    deploy(1);
    assert_eq!(regions(), []);

    stage(Change::Unset {
        path: SettingPath::REGION,
    });
    assert_eq!(
        regions(),
        [("api".to_owned(), None), ("web".to_owned(), None)]
    );

    deploy(2);
    assert_eq!(regions(), []);
}

/// One replica count puts a Service back in the Environment's region, which the
/// change to its replicas alone doesn't show.
#[test]
fn a_plan_lists_the_counts_of_a_service_that_sets_them_by_region_changed_or_not() {
    let (store, who) = shop();
    let counts = || {
        let plan = store.read(&who, &PlanQuery::default()).unwrap();
        serde_json::to_value(plan.replicas).unwrap()
    };
    assert_eq!(counts(), json!({}));
    let edit = Edit {
        environment: EnvironmentRef::default(),
        expect: None,
        changes: vec![Change::Set {
            path: SettingPath::parse("web.replicas").unwrap(),
            value: json!({ "fsn": 2, "syd": 1 }),
        }],
    };
    store.write(&who, &edit).unwrap();
    assert_eq!(counts(), json!({ "web": { "fsn": 2, "syd": 1 } }));

    admit(&store, &who, 1, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(counts(), json!({ "web": { "fsn": 2, "syd": 1 } }));
}

#[test]
fn a_plan_lists_the_rows_of_a_service_that_sets_its_replicas_by_rows() {
    let (store, who) = shop();
    let rows = || {
        let plan = store.read(&who, &PlanQuery::default()).unwrap();
        serde_json::to_value(plan.rows).unwrap()
    };
    assert_eq!(rows(), json!({}));
    let edit = Edit {
        environment: EnvironmentRef::default(),
        expect: None,
        changes: vec![
            Change::Set {
                path: SettingPath::REGION,
                value: json!("fsn"),
            },
            Change::Set {
                path: SettingPath::parse("web.replicas").unwrap(),
                value: json!([{ "pool": "boat", "count": 3 }, { "region": "syd", "count": 1 }]),
            },
        ],
    };
    store.write(&who, &edit).unwrap();
    assert_eq!(
        rows(),
        json!({ "web": [
            { "region": "fsn", "pool": "boat", "count": 3 },
            { "region": "syd", "count": 1 },
        ] })
    );
    let plan = store.read(&who, &PlanQuery::default()).unwrap();
    assert!(
        !plan
            .regions
            .contains_key(&ServiceName::parse("web").unwrap()),
        "{:?}",
        plan.regions
    );
}

#[test]
fn a_plan_names_the_region_a_service_runs_in_once_it_leaves_its_counts_by_region() {
    let (store, who) = shop();
    let stage = |path: SettingPath, value: serde_json::Value| {
        let edit = Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes: vec![Change::Set { path, value }],
        };
        store.write(&who, &edit).unwrap();
    };
    let replicas = |value| stage(SettingPath::parse("web.replicas").unwrap(), value);
    let moves = || {
        store
            .read(&who, &PlanQuery::default())
            .unwrap()
            .regions
            .into_iter()
            .map(|(service, region)| (service.to_string(), region.map(|region| region.to_string())))
            .collect::<Vec<_>>()
    };
    let deploy = |n: u8| {
        admit(&store, &who, n, &[], None).unwrap();
        let a = runner("runner-a");
        store.claim(&id(n), &a).unwrap();
        store
            .record(&id(n), &a, RunEvidence::Prepared(preview(&["web", "api"])))
            .unwrap();
        store
            .record(&id(n), &a, succeeded(&["web", "api"]))
            .unwrap();
    };
    let syd = || Some("syd".to_owned());

    stage(SettingPath::REGION, json!("syd"));
    replicas(json!({ "fsn": 2 }));
    assert_eq!(moves(), [("api".to_owned(), syd())]);
    deploy(1);

    replicas(json!(2));
    assert_eq!(moves(), [("web".to_owned(), syd())]);
    deploy(2);
    assert_eq!(moves(), []);

    replicas(json!({ "syd": 2 }));
    deploy(3);
    replicas(json!(2));
    assert_eq!(
        moves(),
        [],
        "its counts kept it in the Environment's region"
    );

    replicas(json!([{ "region": "fsn", "count": 2 }]));
    deploy(4);
    replicas(json!(2));
    assert_eq!(
        moves(),
        [("web".to_owned(), syd())],
        "its row kept it in fsn"
    );

    replicas(json!([{ "pool": "boat", "count": 2 }]));
    deploy(5);
    replicas(json!(2));
    assert_eq!(moves(), [], "its row followed the Environment's region");
}

/// A region no Server is in and a Volume outside the region leave Services
/// waiting: the Deploy names each with its reason and fails nothing. Refused, the
/// same Services fail it, and those refused for one reason share a clause.
#[test]
fn a_deploy_names_every_service_it_left_not_attempted_and_why() {
    let left = |n: u8, kind: &str| {
        let (store, who) = shop();
        admit(&store, &who, n, &[], None).unwrap();
        let a = runner("runner-a");
        store.claim(&id(n), &a).unwrap();
        let mut prepared = serde_json::to_value(preview(&[])).unwrap();
        let blocked = |service: &str, message: &str| json!({"service": service, "kind": kind, "error": {"code": "conflict", "message": message, "details": {}}});
        prepared["blocked"] = json!([
            blocked("worker", "no Server in fsn"),
            blocked("api", "pg-data is on syd-1"),
            blocked("web", "no Server in fsn"),
        ]);
        let prepared = RunEvidence::Prepared(serde_json::from_value(prepared).unwrap());
        store.record(&id(n), &a, prepared).unwrap();
        store.record(&id(n), &a, succeeded(&[])).unwrap();
        let view = store
            .read(&who, &ployz_store::DeploymentQuery { id: id(n) })
            .unwrap();
        let Some(ployz_store::Outcome::Executed {
            reason, waiting, ..
        }) = view.deployment.outcome
        else {
            panic!("an executed outcome");
        };
        let waiting: Vec<_> = waiting
            .into_iter()
            .map(|waiting| (waiting.service.to_string(), waiting.reason))
            .collect();
        (view.deployment.status, reason, waiting)
    };

    let (status, reason, waiting) = left(1, "wait");
    assert_eq!(status, DeploymentStatus::Applied);
    assert_eq!(reason, None);
    assert_eq!(
        waiting,
        [
            ("api".to_owned(), "pg-data is on syd-1".to_owned()),
            ("web".to_owned(), "no Server in fsn".to_owned()),
            ("worker".to_owned(), "no Server in fsn".to_owned()),
        ]
    );

    let (status, reason, waiting) = left(2, "refusal");
    assert_eq!(status, DeploymentStatus::Failed);
    assert_eq!(
        reason.as_deref(),
        Some("web, worker: no Server in fsn; api: pg-data is on syd-1")
    );
    assert_eq!(waiting, []);
}

#[test]
fn a_region_deploy_that_left_a_service_not_attempted_still_deployed_the_region() {
    let (store, who) = shop();
    let region = || {
        diff(&store, &who)
            .region
            .map(|change| (change.before, change.after))
    };
    let moves = || {
        store
            .read(&who, &PlanQuery::default())
            .unwrap()
            .regions
            .into_iter()
            .map(|(service, region)| (service.to_string(), region.map(|region| region.to_string())))
            .collect::<Vec<_>>()
    };
    let deploy = |n: u8, ran: &[&str], blocked: &[&str]| {
        admit(&store, &who, n, &[], None).unwrap();
        let a = runner("runner-a");
        store.claim(&id(n), &a).unwrap();
        let mut prepared = serde_json::to_value(preview(ran)).unwrap();
        prepared["blocked"] = blocked
            .iter()
            .map(|service| {
                json!({
                    "service": service,
                    "error": {"code": "conflict", "message": "pg-data is on syd-1", "details": {
                        "reason": "volume_outside_region", "volume": "pg-data",
                        "server": "syd-1", "to": "fsn-1"
                    }}
                })
            })
            .collect();
        let prepared = RunEvidence::Prepared(serde_json::from_value(prepared).unwrap());
        store.record(&id(n), &a, prepared).unwrap();
        store.record(&id(n), &a, succeeded(ran)).unwrap();
    };
    let discard = || {
        let discard = Discard {
            paths: Vec::new(),
            environment: EnvironmentRef::default(),
            target: None,
            path: Some(SettingPath::REGION),
            version: None,
        };
        store.write(&who, &discard).unwrap();
    };
    deploy(1, &["web", "api"], &[]);
    let edit = Edit {
        environment: EnvironmentRef::default(),
        expect: None,
        changes: vec![Change::Set {
            path: SettingPath::REGION,
            value: json!("fsn"),
        }],
    };
    store.write(&who, &edit).unwrap();

    // web moves into fsn. api's Volume is outside it, so api is Not attempted.
    deploy(2, &["web"], &["api"]);
    assert_eq!(region(), None);
    assert_eq!(moves(), [("api".to_owned(), Some("fsn".to_owned()))]);

    discard();
    assert_eq!(region(), None);
    assert_eq!(moves(), [("api".to_owned(), Some("fsn".to_owned()))]);
}

#[test]
fn a_roll_back_to_a_version_saved_in_another_region_leaves_the_region_as_it_is() {
    let (store, who) = shop();
    let region = |region: &str| {
        let edit = Edit {
            environment: EnvironmentRef::default(),
            expect: None,
            changes: vec![Change::Set {
                path: SettingPath::REGION,
                value: json!(region),
            }],
        };
        store.write(&who, &edit).unwrap();
    };
    region("syd");
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    region("fsn");
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    apply(&store, 2);

    let revision = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap()
        .deployment
        .saved;
    let preview = store
        .read(
            &who,
            &ployz_store::HistoryPreviewQuery {
                environment: EnvironmentRef::default(),
                revision,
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
                revision,
                action: ployz_store::HistoryAction::Restore,
                change: None,
                version: preview.version,
                accept_overwrite: true,
            },
        )
        .unwrap();

    let staged = diff(&store, &who);
    assert_eq!(staged.region, None);
    assert_eq!(changed(&store, &who), ["web"]);
}

#[test]
fn discarding_everything_names_the_region_it_dropped() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    let edit = Edit {
        environment: EnvironmentRef::default(),
        expect: None,
        changes: vec![Change::Set {
            path: SettingPath::REGION,
            value: json!("fsn"),
        }],
    };
    store.write(&who, &edit).unwrap();
    set_replicas(&store, &who, "web", 3);

    let discarded = store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: None,
                version: None,
            },
        )
        .unwrap();

    assert_eq!(discarded.dropped, ["@environment.region", "web.replicas"]);
    assert_eq!(diff(&store, &who).total_count, 0);
}

#[test]
fn a_staged_region_is_left_to_save_until_a_save_holds_it() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    let edit = Edit {
        environment: EnvironmentRef::default(),
        expect: None,
        changes: vec![Change::Set {
            path: SettingPath::REGION,
            value: json!("fsn"),
        }],
    };
    store.write(&who, &edit).unwrap();

    let staged = diff(&store, &who);
    assert_eq!((staged.total_count, staged.draft_count), (1, 1));

    save(&store, &who);
    let saved = diff(&store, &who);
    assert_eq!((saved.total_count, saved.draft_count), (1, 0));
}

/// What Deployment `n` would lower for `service` if it were admitted now, with its image set
/// to `image`, and the digest of that spec.
fn signed_spec(
    store: &ConfigStore,
    who: &Actor,
    service: &str,
    image: &str,
) -> ployz_core::authority::PayloadDigest {
    let plan = store
        .read(
            who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                target: true,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap();
    let mut spec = plan
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name.as_str() == service)
        .unwrap();
    spec.container.image = image.to_owned();
    ployz_core::authority::PayloadDigest::of(&spec, &plan.namespace).unwrap()
}

/// A Device's signed version of `service` in `namespace` at `digest`, signed at `at`.
fn statement(
    (namespace, service): (&str, &str),
    digest: ployz_core::authority::PayloadDigest,
    at: ployz_core::authority::Timestamp,
) -> ployz_core::authority::Signed<ployz_core::authority::ServiceVersion> {
    use ployz_core::authority::{ServiceVersion, Signed, Signer, SignerKey};
    let signer = Signer::from_seed(&[7; 32]);
    Signed::sign(
        &ServiceVersion {
            forget_older: false,
            cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
            namespace: ployz_core::Namespace::parse(namespace).unwrap(),
            service: ServiceName::parse(service).unwrap(),
            digest,
            signed_at: at,
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            parent: None,
            from: None,
        },
        &signer,
    )
    .unwrap()
}

/// A CI key's signed edit of `parent`: a version of `service` at `digest`.
fn edit(
    service: &str,
    digest: ployz_core::authority::PayloadDigest,
    parent: ployz_core::authority::PayloadDigest,
) -> ployz_core::authority::Signed<ployz_core::authority::ServiceVersion> {
    edit_at(
        service,
        (digest, parent),
        ployz_core::authority::Timestamp::now(),
    )
}

/// As [`edit`], signed at `at`.
fn edit_at(
    service: &str,
    (digest, parent): (
        ployz_core::authority::PayloadDigest,
        ployz_core::authority::PayloadDigest,
    ),
    at: ployz_core::authority::Timestamp,
) -> ployz_core::authority::Signed<ployz_core::authority::ServiceVersion> {
    use ployz_core::authority::{ServiceVersion, Signed, Signer, SignerKey};
    let signer = Signer::from_seed(&[8; 32]);
    Signed::sign(
        &ServiceVersion {
            forget_older: false,
            cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
            namespace: ployz_core::Namespace::parse("shop-production").unwrap(),
            service: ServiceName::parse(service).unwrap(),
            digest,
            signed_at: at,
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            parent: Some(parent),
            from: None,
        },
        &signer,
    )
    .unwrap()
}

/// A Device's signed version of `service` as saved now, with its tag `nginx:1` pinned to
/// `image`.
fn posted(
    store: &ConfigStore,
    who: &Actor,
    service: &str,
    image: &str,
) -> ployz_store::PostedVersion {
    ployz_store::PostedVersion {
        statement: statement(
            ("shop-production", service),
            signed_spec(store, who, service, image),
            ployz_core::authority::Timestamp::now(),
        ),
        pin: Some(ployz_store::TagPin {
            tag: "nginx:1".to_owned(),
            image: image.to_owned(),
        }),
        births: Default::default(),
        source: None,
    }
}

/// The hash the Store keys a kept statement by.
fn kept_hash(
    statement: &ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>,
) -> String {
    let text = serde_json::to_string(statement).unwrap();
    hex::encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()))
}

const P1: &str = "nginx@sha256:1111111111111111111111111111111111111111111111111111111111111111";
const P2: &str = "nginx@sha256:2222222222222222222222222222222222222222222222222222222222222222";

/// Admit a Deploy of every Service as `n`, carrying `versions`.
fn admit_with(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    versions: Vec<ployz_store::PostedVersion>,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Deploy(Deploy {
            id: id(n),
            environment: EnvironmentRef::default(),
            services: Vec::new(),
            version: None,
            upload: None,
            accept_volume_loss: Vec::new(),
            message: None,
            prune: false,
            no_prune: false,
            versions,
            copies: Vec::new(),
            recreate: Vec::new(),
            rule: None,
            at: Default::default(),
            selected: Vec::new(),
        }),
        &Trusted::default(),
    )
}

fn admit_signed(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    versions: Vec<ployz_store::PostedVersion>,
) -> DeploymentSummary {
    admit_with(store, who, n, versions).unwrap()
}

/// The image Deployment `n` pins `service` to, and how many signed versions it sends.
fn runs(store: &ConfigStore, n: u8, service: &str) -> Option<(String, usize)> {
    let claimed = store.claim(&id(n), &runner("runner-a")).unwrap();
    let pinned = claimed.ran.get(&ServiceName::parse(service).unwrap())?;
    let image = pinned.ran.pin.as_ref().map(|pin| pin.image.clone())?;
    Some((image, pinned.versions.len()))
}

fn web_runs(store: &ConfigStore, n: u8) -> Option<(String, usize)> {
    runs(store, n, "web")
}

fn set(store: &ConfigStore, who: &Actor, path: &str, value: serde_json::Value) {
    store
        .write(
            who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse(path).unwrap(),
                    value,
                }],
            },
        )
        .unwrap();
}

#[test]
fn a_rollback_runs_the_image_its_source_ran_after_the_tag_moved() {
    let (store, who) = shop();
    admit_signed(&store, &who, 1, vec![posted(&store, &who, "web", P1)]);
    assert_eq!(web_runs(&store, 1), Some((P1.to_owned(), 1)));
    apply(&store, 1);
    set_replicas(&store, &who, "web", 2);
    admit_signed(&store, &who, 2, vec![posted(&store, &who, "web", P2)]);
    apply(&store, 2);

    retry(&store, &who, 3, 1).unwrap();
    assert_eq!(web_runs(&store, 3), Some((P1.to_owned(), 1)));
    apply(&store, 3);

    // A scale after the rollback keeps running what the rollback ran.
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 4, &[], None).unwrap();
    assert_eq!(web_runs(&store, 4), Some((P1.to_owned(), 1)));
}

#[test]
fn a_deploy_without_a_signature_runs_no_older_pin_once_the_tag_changed() {
    let (store, who) = shop();
    admit_signed(&store, &who, 1, vec![posted(&store, &who, "web", P1)]);
    apply(&store, 1);
    set(&store, &who, "web.image", json!("nginx:2"));
    admit(&store, &who, 2, &[], None).unwrap();
    assert_eq!(web_runs(&store, 2), None);
}

#[test]
fn a_deploy_that_changes_a_signed_setting_runs_the_tag_not_the_last_pin() {
    let (store, who) = shop();
    admit_signed(&store, &who, 1, vec![posted(&store, &who, "web", P1)]);
    apply(&store, 1);
    // A free Service's variable changes after its tag moved: it runs what the tag names.
    set(&store, &who, "web.env.GREETING", json!("hello"));
    admit(&store, &who, 2, &[], None).unwrap();
    assert_eq!(web_runs(&store, 2), None);
}

/// A Provisioned Volume's Service lists one region, which its signature covers. A Deploy
/// that only changes that region still runs the image the last one pinned, though its tag
/// moved since, so a move to the new region finds that Deploy's signature for what runs.
#[test]
fn a_region_change_of_a_service_with_a_volume_keeps_its_pin() {
    let (store, who) = shop();
    data_volume_of(
        &store,
        &who,
        ployz_core::config::VolumeKind::provisioned_default(),
    );
    admit_signed(&store, &who, 1, vec![posted(&store, &who, "web", P1)]);
    assert_eq!(web_runs(&store, 1), Some((P1.to_owned(), 1)));
    apply(&store, 1);
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::REGION,
                    value: json!("fsn"),
                }],
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    assert_eq!(web_runs(&store, 2), Some((P1.to_owned(), 0)));
}

/// A Service whose data no move takes along, here on a Docker Volume, keeps no pin when
/// only its region changes: the Deploy resolves its tag again, as for any signed change.
#[test]
fn a_region_change_of_a_service_without_a_provisioned_volume_drops_its_pin() {
    let (store, who) = shop();
    data_volume(&store, &who);
    admit_signed(&store, &who, 1, vec![posted(&store, &who, "web", P1)]);
    apply(&store, 1);
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::REGION,
                    value: json!("fsn"),
                }],
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    assert_eq!(web_runs(&store, 2), None);
}

#[test]
fn a_service_saved_by_digest_records_the_digest_it_sends() {
    let (store, who) = shop();
    set(&store, &who, "web.image", json!(P1));
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    set(&store, &who, "web.image", json!(P2));
    admit(&store, &who, 2, &[], None).unwrap();
    let claimed = store.claim(&id(2), &runner("runner-a")).unwrap();
    let web = ServiceName::parse("web").unwrap();
    let spec = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name == web)
        .unwrap();
    assert_eq!(spec.container.image, P2);
    assert_eq!(
        claimed.ran[&web].ran.digest,
        ployz_core::authority::PayloadDigest::of(spec, &claimed.intent.namespace).unwrap()
    );
}

#[test]
fn a_rollback_to_a_deployment_from_before_pins_were_kept_borrows_no_later_pin() {
    let (store, who, url, _dir) = own_shop();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    legacy(&url, 1);
    set_replicas(&store, &who, "web", 2);
    admit_signed(
        &store,
        &who,
        2,
        vec![
            posted(&store, &who, "web", P2),
            posted(&store, &who, "api", P2),
        ],
    );
    apply(&store, 2);

    retry(&store, &who, 3, 1).unwrap();
    // #1 pinned nothing, so each Service runs its tag as #1 did.
    assert_eq!(web_runs(&store, 3), None);
    assert_eq!(runs(&store, 3, "api"), None);
}

#[test]
fn a_rollback_across_the_upgrade_runs_the_pin_a_device_approved_after_the_tag_moved() {
    let (store, who, url, dir) = own_shop();
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    let digest = signed_spec(&store, &who, "web", P1);
    let store = upgraded(store, &url, 1, &approval(digest, |_| {}));

    // The tag moved to P2, and a Device deployed it.
    set_replicas(&store, &who, "web", 2);
    admit_signed(&store, &who, 2, vec![posted(&store, &who, "web", P2)]);
    apply(&store, 2);

    retry(&store, &who, 3, 1).unwrap();
    assert_eq!(web_runs(&store, 3), Some((P1.to_owned(), 0)));
    drop(dir);
}

#[test]
fn a_rollback_across_the_upgrade_runs_no_pin_from_an_approval_the_claim_would_not_read() {
    for missing in ["cluster", "operation", "signer"] {
        let (store, who, url, dir) = own_shop();
        admit(&store, &who, 1, &[], None).unwrap();
        apply(&store, 1);
        let digest = signed_spec(&store, &who, "web", P1);
        let store = upgraded(
            store,
            &url,
            1,
            &approval(digest, |body| drop(body.remove(missing))),
        );
        set_replicas(&store, &who, "web", 2);
        admit_signed(&store, &who, 2, vec![posted(&store, &who, "web", P2)]);
        apply(&store, 2);

        retry(&store, &who, 3, 1).unwrap();
        assert_eq!(web_runs(&store, 3), None, "without {missing}");
        drop(dir);
    }
}

/// Leave Deployment `n` as a Store at 0049 left one a Device approved before signed
/// versions, with `approval` kept and nothing recorded as what it ran, and reopen the
/// Store on this build, which replays 0050 alone: the later migrations already ran.
fn upgraded(store: ConfigStore, url: &str, n: u8, approval: &str) -> ConfigStore {
    legacy(url, n);
    for sql in [
        format!(
            "UPDATE config_deployment SET deploy_approval = '{approval}' WHERE id = '{}'",
            id(n)
        ),
        "DELETE FROM config_migration WHERE name = '0050_approved_pins'".to_owned(),
    ] {
        backend::execute(url, &sql);
    }
    drop(store);
    ConfigStore::open(url, backend::key()).unwrap()
}

/// A Device's approval of Deployment 1 that pins web's tag to P1 at `digest`, as a CLI
/// before signed versions signed it, with `edit` applied to its body.
fn approval(
    digest: ployz_core::authority::PayloadDigest,
    edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> String {
    use ployz_core::authority::{Purpose, Signed, Signer, SignerKey, Statement, Timestamp};

    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(transparent)]
    struct Historical(serde_json::Value);
    impl Statement for Historical {
        const PURPOSE: Purpose = Purpose::Workflow;
    }

    let signer = Signer::from_seed(&[7; 32]);
    let at = Timestamp::now();
    let mut body = json!({
        "cluster": ployz_core::SealingPublicKey::from_bytes([9; 32]),
        "operation": ployz_core::OperationId::from_uuid(id(1).as_str()).unwrap(),
        "namespace": "shop-production",
        "machines": [],
        "services": [{ "name": "web", "digest": digest, "image": P1 }],
        "issued_at": at,
        "expires_at": at.plus(600_000),
        "signer": SignerKey::Device(signer.public().into()),
    });
    edit(body.as_object_mut().unwrap());
    serde_json::to_string(&Signed::sign(&Historical(body), &signer).unwrap()).unwrap()
}

#[test]
fn two_services_with_one_signer_keep_their_own_pins() {
    let (store, who) = shop();
    admit_signed(
        &store,
        &who,
        1,
        vec![
            posted(&store, &who, "web", P1),
            posted(&store, &who, "api", P2),
        ],
    );
    assert_eq!(
        (web_runs(&store, 1), runs(&store, 1, "api")),
        (Some((P1.to_owned(), 1)), Some((P2.to_owned(), 1)))
    );
}

/// Apply web and api signed at P1, then make web read api's address, so a Deploy of web
/// alone also ships api, unchanged.
fn web_reads_api(store: &ConfigStore, who: &Actor) {
    admit_signed(
        store,
        who,
        1,
        vec![posted(store, who, "web", P1), posted(store, who, "api", P1)],
    );
    apply(store, 1);
    set(
        store,
        who,
        "web.env.API",
        json!("${{ api.PLOYZ_PRIVATE_DOMAIN }}"),
    );
}

/// Admit a Deploy of `services` alone as `n`, carrying `versions`.
fn admit_services(
    store: &ConfigStore,
    who: &Actor,
    (n, services): (u8, &[&str]),
    versions: Vec<ployz_store::PostedVersion>,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Deploy(Deploy {
            id: id(n),
            environment: EnvironmentRef::default(),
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
            versions,
            copies: Vec::new(),
            recreate: Vec::new(),
            rule: None,
            at: Default::default(),
            selected: Vec::new(),
        }),
        &Trusted::default(),
    )
}

/// The digest Deployment `n` runs `service` at, and the digest each signed version it
/// sends for it names.
fn admitted_by(
    store: &ConfigStore,
    n: u8,
    service: &str,
) -> (
    ployz_core::authority::PayloadDigest,
    Vec<ployz_core::authority::PayloadDigest>,
) {
    let claimed = store.claim(&id(n), &runner("runner-a")).unwrap();
    let ran = &claimed.ran[&ServiceName::parse(service).unwrap()];
    let signed = ran
        .versions
        .iter()
        .map(|version| version.open().unwrap().digest)
        .collect();
    (ran.ran.digest, signed)
}

#[test]
fn a_key_that_signs_only_the_service_it_deploys_ships_a_service_it_references_under_what_a_person_signed()
 {
    let (store, who) = shop();
    web_reads_api(&store, &who);
    let api = signed_spec(&store, &who, "api", P1);
    let root = signed_spec(&store, &who, "web", P1);
    let child = |n: u8, recreate: Vec<ServiceName>| {
        let version = ployz_store::PostedVersion {
            statement: edit("web", signed_spec(&store, &who, "web", P2), root),
            pin: Some(ployz_store::TagPin {
                tag: "nginx:1".to_owned(),
                image: P2.to_owned(),
            }),
            births: Default::default(),
            source: None,
        };
        store
            .write_trusted(
                &who,
                &Admit::Deploy(Deploy {
                    id: id(n),
                    environment: EnvironmentRef::default(),
                    services: vec![ServiceName::parse("web").unwrap()],
                    version: None,
                    upload: None,
                    accept_volume_loss: Vec::new(),
                    message: None,
                    prune: false,
                    no_prune: false,
                    versions: vec![version],
                    copies: Vec::new(),
                    recreate,
                    rule: None,
                    at: Default::default(),
                    selected: Vec::new(),
                }),
                &Trusted::default(),
            )
            .unwrap();
    };
    let web = ServiceName::parse("web").unwrap();
    let api_name = ServiceName::parse("api").unwrap();
    // A silent `deploy web --image`, then a key rotation's redeploy of what it signed.
    for (n, recreate) in [(2, Vec::new()), (3, vec![web.clone()])] {
        child(n, recreate.clone());
        assert_eq!(admitted_by(&store, n, "api"), (api, vec![api]), "#{n}");
        let options = apply(&store, n).options;
        assert_eq!(options.recreates(&web), !recreate.is_empty(), "#{n}");
        // The rotation ships api only because web reads it: its Container stays.
        assert!(!options.recreates(&api_name), "#{n}");
    }
}

// Catches a retry that starts with no recreate list: a key rotation's Deployment that
// failed before replacing web must replace it when retried, and when that retry is.
#[test]
fn a_retry_of_a_rotation_recreates_what_the_rotation_did() {
    let (store, who) = shop();
    web_reads_api(&store, &who);
    let root = signed_spec(&store, &who, "web", P1);
    let web = ServiceName::parse("web").unwrap();
    store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                copies: Vec::new(),
                id: id(2),
                environment: EnvironmentRef::default(),
                services: vec![web.clone()],
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: vec![ployz_store::PostedVersion {
                    statement: edit("web", signed_spec(&store, &who, "web", P2), root),
                    pin: Some(ployz_store::TagPin {
                        tag: "nginx:1".to_owned(),
                        image: P2.to_owned(),
                    }),
                    births: Default::default(),
                    source: None,
                }],
                recreate: vec![web.clone()],
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted::default(),
        )
        .unwrap();
    let fail = |n: u8| {
        let a = runner("runner-a");
        let intent = store.claim(&id(n), &a).unwrap().intent;
        store
            .record(&id(n), &a, RunEvidence::NotExecuted("stopped".into()))
            .unwrap();
        intent.options
    };
    assert!(fail(2).recreates(&web));
    retry(&store, &who, 3, 2).unwrap();
    assert!(
        fail(3).recreates(&web),
        "a retry recreates what its source did"
    );
    retry(&store, &who, 4, 3).unwrap();
    let options = apply(&store, 4).options;
    assert!(options.recreates(&web), "so does a retry of a retry");
    assert!(!options.recreates(&ServiceName::parse("api").unwrap()));
}

#[test]
fn a_deploy_of_one_service_runs_each_version_its_plan_asks_a_device_to_sign() {
    let (store, who) = shop();
    web_reads_api(&store, &who);
    let plan = store
        .read(
            &who,
            &PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("web").unwrap()],
                target: true,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap();
    // A Device signs every spec the plan shows it, the tag now pointing at P2.
    let signed: Vec<(String, String, usize)> = plan
        .target
        .unwrap()
        .iter()
        .map(|spec| (spec.name.to_string(), P2.to_owned(), 1))
        .collect();
    let versions = signed
        .iter()
        .map(|(service, image, _)| posted(&store, &who, service, image))
        .collect();
    admit_services(&store, &who, (2, &["web"]), versions).unwrap();
    let claimed = store.claim(&id(2), &runner("runner-a")).unwrap();
    let ran: Vec<(String, String, usize)> = claimed
        .intent
        .target
        .iter()
        .map(|spec| {
            let pinned = &claimed.ran[&spec.name];
            let image = pinned.ran.pin.as_ref().unwrap().image.clone();
            (spec.name.to_string(), image, pinned.versions.len())
        })
        .collect();
    assert_eq!(ran, signed);
}

#[test]
fn a_new_version_of_a_service_a_deploy_of_one_service_references_stays_once_it_ran() {
    let (store, who) = shop();
    web_reads_api(&store, &who);
    let versions = vec![
        posted(&store, &who, "web", P1),
        posted(&store, &who, "api", P2),
    ];
    admit_services(&store, &who, (2, &["web"]), versions).unwrap();
    assert_eq!(runs(&store, 2, "api"), Some((P2.to_owned(), 1)));
    apply(&store, 2);
    // A Deploy that signs nothing new for api reuses what ran last, not the older P1.
    let web = posted(&store, &who, "web", P1);
    admit_services(&store, &who, (3, &["web"]), vec![web]).unwrap();
    assert_eq!(runs(&store, 3, "api"), Some((P2.to_owned(), 1)));
}

/// `version` signed again to forget every older version of its Service, as a Deploy
/// with `--forget-older` signs it.
fn forgetting(mut version: ployz_store::PostedVersion) -> ployz_store::PostedVersion {
    let mut body = version.statement.open().unwrap();
    body.forget_older = true;
    let signer = ployz_core::authority::Signer::from_seed(&[7; 32]);
    version.statement = ployz_core::authority::Signed::sign(&body, &signer).unwrap();
    version
}

#[test]
fn a_deploy_of_one_service_that_forgets_older_versions_runs_what_it_forgot_them_for() {
    let (store, who) = shop();
    web_reads_api(&store, &who);
    // The CLI sends api's forget to every Server, whose floor for api then passes P1.
    let api = forgetting(posted(&store, &who, "api", P2));
    let versions = vec![forgetting(posted(&store, &who, "web", P1)), api.clone()];
    admit_services(&store, &who, (2, &["web"]), versions).unwrap();
    let claimed = store.claim(&id(2), &runner("runner-a")).unwrap();
    let pinned = &claimed.ran[&ServiceName::parse("api").unwrap()];
    assert_eq!(
        pinned.ran.pin.as_ref().map(|pin| pin.image.as_str()),
        Some(P2)
    );
    assert_eq!(pinned.versions, [api.statement]);
}

#[test]
fn a_retry_that_rolls_back_a_service_it_references_records_the_image_it_ran() {
    let (store, who) = shop();
    set(&store, &who, "api.image", json!(P1));
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    set(
        &store,
        &who,
        "web.env.API",
        json!("${{ api.PLOYZ_PRIVATE_DOMAIN }}"),
    );
    admit_services(&store, &who, (2, &["web"]), Vec::new()).unwrap();
    store.claim(&id(2), &runner("runner-a")).unwrap();
    store
        .record(
            &id(2),
            &runner("runner-a"),
            RunEvidence::NotExecuted("stopped".into()),
        )
        .unwrap();
    set(&store, &who, "api.image", json!(P2));
    admit_services(&store, &who, (3, &["api"]), Vec::new()).unwrap();
    apply(&store, 3);
    assert_eq!(changed(&store, &who), ["web"]);

    retry_of(&store, &who, (4, 2)).unwrap();
    let ran = apply(&store, 4);
    let api = ran
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "api")
        .unwrap();
    assert_eq!(api.container.image, P1);
    // api runs P1 again, so the P2 saved since is staged once more.
    assert_eq!(changed(&store, &who), ["api"]);
}

#[test]
fn a_deploy_keeps_only_versions_of_its_own_services_and_never_replaces_a_kept_one() {
    let (store, who) = shop();
    let digest = signed_spec(&store, &who, "web", P1);
    let at = ployz_core::authority::Timestamp::now();
    let version = |namespace, service| ployz_store::PostedVersion {
        statement: statement((namespace, service), digest, at),
        pin: None,
        births: Default::default(),
        source: None,
    };
    for refused in [
        vec![version("shop-staging", "web")],
        vec![version("shop-production", "db")],
        vec![
            version("shop-production", "web"),
            version("shop-production", "web"),
        ],
    ] {
        assert_eq!(
            code(admit_with(&store, &who, 1, refused)),
            RpcErrorCode::InvalidArgument
        );
    }
    let first = posted(&store, &who, "web", P1);
    admit_signed(&store, &who, 1, vec![first.clone()]);
    apply(&store, 1);
    let mut later = first.clone();
    later.statement = statement(("shop-production", "web"), digest, at.plus(1_000));
    admit_signed(&store, &who, 2, vec![later.clone()]);
    // What a signed-in CLI's drain reads from Cloud.
    let kept = store
        .read(
            &who,
            &ployz_store::VersionsQuery {
                namespace: ployz_core::Namespace::parse("shop-production").unwrap(),
                service: ServiceName::parse("web").unwrap(),
                digest,
                image: None,
            },
        )
        .unwrap()
        .versions;
    assert!(kept.contains(&first.statement), "{kept:?}");
    assert!(kept.contains(&later.statement), "{kept:?}");
}

/// Leave Deployment `n` as 0049 leaves one admitted before the Store kept what each
/// Deployment ran.
fn legacy(url: &str, n: u8) {
    backend::execute(
        url,
        &format!(
            "UPDATE config_deployment SET ran = '{{\"origin\":\"legacy\",\"services\":{{}}}}' \
             WHERE id = '{}'",
            id(n)
        ),
    );
}

#[test]
fn a_deploy_from_before_pins_were_kept_runs_its_tag_not_a_later_pin() {
    let (store, who, url, _dir) = own_shop();
    admit_signed(&store, &who, 1, vec![posted(&store, &who, "web", P1)]);
    apply(&store, 1);
    set_replicas(&store, &who, "web", 2);
    admit(&store, &who, 2, &[], None).unwrap();
    legacy(&url, 2);
    assert_eq!(web_runs(&store, 2), None);
}

#[test]
fn a_deploy_carries_one_signed_version_for_each_of_more_services_than_a_request_presents() {
    let (store, who) = shop();
    let names: Vec<String> = (0..31).map(|n| format!("worker-{n}")).collect();
    for (n, name) in names.iter().enumerate() {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(format!(
                        "00000000-0000-4000-8000-0000000002{n:02}"
                    ))
                    .unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    image: Some("nginx:1".into()),
                    template: None,
                },
            )
            .unwrap();
    }
    let services: Vec<&str> = ["web", "api"]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .collect();
    let versions = services
        .iter()
        .map(|service| posted(&store, &who, service, P1))
        .collect();
    admit_signed(&store, &who, 1, versions);
    let claimed = store.claim(&id(1), &runner("runner-a")).unwrap();
    let pins: Vec<_> = claimed
        .ran
        .values()
        .map(|pinned| {
            (
                pinned.ran.pin.as_ref().map(|pin| pin.image.as_str()),
                pinned.versions.len(),
            )
        })
        .collect();
    assert_eq!(pins, vec![(Some(P1), 1); 33]);
}

const DATA: &str = "00000000-0000-4000-8000-000000000005";

/// Stage a Docker Volume `data` mounted by `web` at `/data`.
fn data_volume(store: &ConfigStore, who: &Actor) {
    data_volume_of(store, who, ployz_core::config::VolumeKind::Docker {});
}

fn data_volume_of(store: &ConfigStore, who: &Actor, storage: ployz_core::config::VolumeKind) {
    store
        .write(
            who,
            &ployz_store::CreateVolume {
                id: ployz_store::VolumeId::parse(DATA).unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("data").unwrap(),
                storage,
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
}

fn plan_at(store: &ConfigStore, who: &Actor, environment: EnvironmentRef) -> ployz_store::PlanView {
    store
        .read(
            who,
            &PlanQuery {
                reapply: Vec::new(),
                environment,
                services: Vec::new(),
                target: true,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap()
}

/// The birth `spec` carries for the Volume declared as `vol-<DATA>`.
fn data_birth(spec: &ployz_core::RequestedServiceSpec) -> Option<ployz_core::VolumeBirth> {
    spec.volume_graph()
        .volumes()
        .iter()
        .find(|volume| {
            volume.source.docker_volume_name().map(|name| name.as_str())
                == Some(format!("vol-{DATA}").as_str())
        })
        .and_then(|volume| volume.source.birth().cloned())
}

/// `web` signed as the plan lowers it now, minting every Volume the plan lists as unborn.
fn signed_web(store: &ConfigStore, who: &Actor) -> ployz_store::PostedVersion {
    signed_web_moving(store, who, true)
}

/// [`signed_web`], minting a Volume a staged move fills as an ordinary new one unless
/// `moving`.
fn signed_web_moving(store: &ConfigStore, who: &Actor, moving: bool) -> ployz_store::PostedVersion {
    signed(store, who, moving, &["web"]).remove(0)
}

fn signed(
    store: &ConfigStore,
    who: &Actor,
    moving: bool,
    services: &[&str],
) -> Vec<ployz_store::PostedVersion> {
    use ployz_core::BirthNonce;
    use ployz_core::authority::{PayloadDigest, Timestamp, birth};
    let plan = plan_at(store, who, EnvironmentRef::default());
    let mut target = plan.target.unwrap();
    let mut volumes = plan.volumes;
    for planned in volumes.values_mut() {
        planned.moved &= moving;
    }
    let now = Timestamp::now();
    let minted = birth::mint(
        &mut target,
        (&plan.namespace, &volumes, None),
        now,
        |_| BirthNonce::from_bytes([4; 16]),
        |_, _| Some(ployz_core::MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    services
        .iter()
        .map(|service| {
            let mut spec = target
                .iter()
                .find(|spec| spec.name.as_str() == *service)
                .unwrap()
                .clone();
            spec.container.image = P1.to_owned();
            ployz_store::PostedVersion {
                statement: statement(
                    (plan.namespace.as_str(), service),
                    PayloadDigest::of(&spec, &plan.namespace).unwrap(),
                    now,
                ),
                pin: Some(ployz_store::TagPin {
                    tag: "nginx:1".to_owned(),
                    image: P1.to_owned(),
                }),
                births: birth::carried(&spec, &minted),
                source: None,
            }
        })
        .collect()
}

/// Each Service the plan says a person's Deploy must sign, and why.
fn unsigned(store: &ConfigStore, who: &Actor) -> Vec<(String, ployz_store::Needs)> {
    plan_at(store, who, EnvironmentRef::default())
        .unsigned
        .into_iter()
        .map(|entry| (entry.service.as_str().to_owned(), entry.needs))
        .collect()
}

#[test]
fn a_plan_asks_to_sign_each_service_until_a_kept_version_covers_its_run() {
    let (store, who) = shop();
    data_volume(&store, &who);
    let api = ("api".to_owned(), ployz_store::Needs::Version);
    assert_eq!(
        unsigned(&store, &who),
        [("web".to_owned(), ployz_store::Needs::Version), api.clone()]
    );
    admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
    apply(&store, 1);
    // web runs its tag as #1 pinned it, which its kept version covers.
    set_replicas(&store, &who, "api", 2);
    assert_eq!(unsigned(&store, &who), std::slice::from_ref(&api));
    set(&store, &who, "web.env.GREETING", json!("hello"));
    assert_eq!(
        unsigned(&store, &who),
        [("web".to_owned(), ployz_store::Needs::Version), api]
    );
}

#[test]
fn a_plan_asks_for_a_digest_for_a_tag_pulled_with_a_login() {
    let (store, who) = shop();
    set(
        &store,
        &who,
        "web.registryCredential",
        ployz_store::testing::sealed_login("pull-token"),
    );
    let api = ("api".to_owned(), ployz_store::Needs::Version);
    assert_eq!(
        unsigned(&store, &who),
        [("web".to_owned(), ployz_store::Needs::Digest), api.clone()]
    );
    set(&store, &who, "web.image", json!(P1));
    assert_eq!(
        unsigned(&store, &who),
        [("web".to_owned(), ployz_store::Needs::Version), api]
    );
}

/// The approval that first mounts a Volume makes its birth. The Store records the one a
/// signed version posts, the runner's spec carries it so the signature covers it, and it
/// stays through a Volume and a Service rename, which each take one ordinary approval.
#[test]
fn the_birth_a_signed_version_posts_is_what_every_later_spec_carries() {
    let (store, who) = shop();
    data_volume_of(
        &store,
        &who,
        ployz_core::config::VolumeKind::provisioned_default(),
    );
    let declared = ployz_core::DockerVolumeName::for_resource(DATA).unwrap();
    let plan = plan_at(&store, &who, EnvironmentRef::default());
    assert!(plan.volumes[&declared].unborn, "{:?}", plan.volumes);
    let posted = signed_web(&store, &who);
    let birth = posted.births[&declared].clone();
    assert!(birth.first_on.is_some());
    admit_signed(&store, &who, 1, vec![posted.clone()]);

    let claimed = store.claim(&id(1), &runner("runner-a")).unwrap();
    let web = claimed
        .intent
        .target
        .iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(data_birth(web), Some(birth.clone()));
    let ran = &claimed.ran[&ServiceName::parse("web").unwrap()];
    assert_eq!(
        ran.versions,
        [posted.statement],
        "the runner's spec is the signed one"
    );
    apply(&store, 1);

    let again = plan_at(&store, &who, EnvironmentRef::default());
    assert!(!again.volumes[&declared].unborn);
    store
        .write(
            &who,
            &ployz_store::RenameVolume {
                environment: EnvironmentRef::default(),
                volume: ployz_store::VolumeName::parse("data").unwrap(),
                name: ployz_store::VolumeName::parse("files").unwrap(),
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("front").unwrap(),
            },
        )
        .unwrap();
    let renamed = plan_at(&store, &who, EnvironmentRef::default());
    assert_eq!(renamed.volumes[&declared].name, "files");
    // A Service keeps its private address, which its spec runs as, through a rename.
    let front = renamed
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        data_birth(&front),
        Some(birth),
        "the renamed Volume keeps its data"
    );
}

/// A birth is recorded once: another approval's birth for the same Volume, or a birth for
/// a Volume whose data a Server may already hold, is refused and records nothing.
#[test]
fn a_volume_is_born_once_and_never_over_data_it_holds() {
    let (store, who) = shop();
    data_volume(&store, &who);
    let first = signed_web(&store, &who);
    let mut second = signed_web(&store, &who);
    for birth in second.births.values_mut() {
        birth.nonce = ployz_core::BirthNonce::from_bytes([5; 16]);
    }
    admit_signed(&store, &who, 1, vec![first.clone()]);
    apply(&store, 1);
    assert_eq!(
        code(admit_with(&store, &who, 2, vec![second])),
        RpcErrorCode::Conflict
    );
    // The same birth posted again, as a retry posts it, changes nothing.
    admit_signed(&store, &who, 2, vec![first]);

    // A Volume a Deploy prepared before births holds Legacy data.
    let (store, who) = shop();
    data_volume(&store, &who);
    let unsigned = signed_web(&store, &who);
    admit(&store, &who, 1, &[], None).unwrap();
    apply(&store, 1);
    assert!(
        !plan_at(&store, &who, EnvironmentRef::default())
            .volumes
            .values()
            .any(|v| v.unborn)
    );
    assert_eq!(
        code(admit_with(&store, &who, 2, vec![unsigned])),
        RpcErrorCode::InvalidArgument
    );
    let web = plan_at(&store, &who, EnvironmentRef::default())
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(data_birth(&web), None, "Legacy data stays Legacy");

    let adopting = adopting_web(&store, &who);
    let birth = adopting.births.values().next().unwrap().clone();
    admit_signed(&store, &who, 2, vec![adopting]);
    let web = plan_at(&store, &who, EnvironmentRef::default())
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        data_birth(&web),
        Some(birth),
        "adopted data keeps its birth"
    );

    let (store, who) = shop();
    data_volume(&store, &who);
    assert_eq!(
        code(admit_with(
            &store,
            &who,
            1,
            vec![adopting_web(&store, &who)]
        )),
        RpcErrorCode::InvalidArgument,
        "a Volume that holds no data has nothing to adopt"
    );
}

fn adopting_web(store: &ConfigStore, who: &Actor) -> ployz_store::PostedVersion {
    use ployz_core::authority::{PayloadDigest, Timestamp};
    use ployz_core::{BirthNonce, MachineId, VolumeBirth};
    let plan = plan_at(store, who, EnvironmentRef::default());
    let now = Timestamp::now();
    let mut spec = plan
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    let mut births = ployz_core::authority::Births::new();
    spec.mount_graph = spec.mount_graph.with_births(|name| {
        let birth = VolumeBirth {
            namespace: plan.namespace.clone(),
            name: plan.volumes.get(name)?.name.clone(),
            made_at: now,
            nonce: BirthNonce::from_bytes([6; 16]),
            adopts: Some(MachineId::parse("6".repeat(32)).unwrap()),
            first_on: None,
            restored: false,
        };
        births.insert(name.clone(), birth.clone());
        Some(birth)
    });
    spec.container.image = P1.to_owned();
    ployz_store::PostedVersion {
        statement: statement(
            ("shop-production", "web"),
            PayloadDigest::of(&spec, &plan.namespace).unwrap(),
            now,
        ),
        pin: Some(ployz_store::TagPin {
            tag: "nginx:1".to_owned(),
            image: P1.to_owned(),
        }),
        births,
        source: None,
    }
}

/// A Branch's Own Copy of a born Volume starts empty: its plan lists it unborn and lowers
/// no birth, so its first approval mints its own.
#[test]
fn a_copy_of_a_born_volume_is_unborn() {
    let (store, who) = shop();
    data_volume(&store, &who);
    admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
    apply(&store, 1);
    let staging = EnvironmentRef {
        project: Some(ployz_store::ProjectName::parse("shop").unwrap()),
        environment: Some(ployz_store::EnvironmentName::parse("staging").unwrap()),
    };
    store
        .write(
            &who,
            &ployz_store::CreateEnvironment {
                id: EnvironmentId::parse("00000000-0000-4000-8000-000000000099").unwrap(),
                project: None,
                name: ployz_store::EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: Some(ployz_store::EnvironmentName::parse("production").unwrap()),
            },
        )
        .unwrap();
    let plan = plan_at(&store, &who, staging);
    assert!(!plan.volumes.is_empty());
    assert!(
        plan.volumes.values().all(|volume| volume.unborn),
        "{:?}",
        plan.volumes
    );
    for spec in plan.target.unwrap() {
        assert!(
            spec.volume_graph()
                .volumes()
                .iter()
                .all(|volume| volume.source.birth().is_none()),
            "{spec:?}"
        );
    }
}

#[test]
fn a_runner_sends_a_ci_edit_with_the_version_a_person_approved_that_it_names() {
    let (store, who) = shop();
    let web = ServiceName::parse("web").unwrap();
    let parents = |store: &ConfigStore| {
        store
            .read(
                &who,
                &ployz_store::ParentQuery {
                    environment: EnvironmentRef::default(),
                    services: vec![web.clone(), ServiceName::parse("api").unwrap()],
                },
            )
            .unwrap()
    };
    assert_eq!(
        parents(&store).services.get(&web),
        Some(&ployz_store::Parent::Missing { deployed: false })
    );

    let root = posted(&store, &who, "web", P1);
    admit_signed(&store, &who, 1, vec![root.clone()]);
    apply(&store, 1);
    let root_digest = root.statement.open().unwrap().digest;
    let child = edit("web", signed_spec(&store, &who, "web", P2), root_digest);
    admit_signed(
        &store,
        &who,
        2,
        vec![ployz_store::PostedVersion {
            statement: child.clone(),
            pin: Some(ployz_store::TagPin {
                tag: "nginx:1".to_owned(),
                image: P2.to_owned(),
            }),
            births: Default::default(),
            source: None,
        }],
    );

    let claimed = store.claim(&id(2), &runner("runner-a")).unwrap();
    assert_eq!(
        claimed.ran.get(&web).unwrap().versions,
        vec![child, root.statement.clone()]
    );

    let view = parents(&store);
    let Some(ployz_store::Parent::Signed {
        statement,
        spec,
        pin,
    }) = view.services.get(&web)
    else {
        panic!("{view:?}");
    };
    assert_eq!(statement, &root.statement);
    assert_eq!(pin, &root.pin);
    assert_eq!(spec.container.image, P1);
    assert_eq!(
        ployz_core::authority::PayloadDigest::of(spec, &view.namespace).unwrap(),
        root_digest
    );
    assert_eq!(
        view.services.get(&ServiceName::parse("api").unwrap()),
        Some(&ployz_store::Parent::Missing { deployed: true }),
        "api runs its tag, which nobody signed"
    );
}

#[test]
fn edits_of_the_same_digest_never_crowd_out_the_version_a_person_approved() {
    use ployz_core::authority::Timestamp;
    let (store, who) = shop();
    let web = ServiceName::parse("web").unwrap();
    let digest = signed_spec(&store, &who, "web", P1);
    let at = |n: u64| Timestamp::from_millis(1_700_000_000_000 + n).unwrap();
    // The Store keeps time in seconds and orders rows kept in one second by this hash,
    // so the root sorts after every edit kept beside it.
    let root = (0..)
        .map(|n| statement(("shop-production", "web"), digest, at(n)))
        .find(|root| kept_hash(root).starts_with('f'))
        .unwrap();
    let root = ployz_store::PostedVersion {
        statement: root,
        ..posted(&store, &who, "web", P1)
    };
    admit_signed(&store, &who, 1, vec![root.clone()]);
    apply(&store, 1);
    let edits: Vec<_> = (0..)
        .map(|n| edit_at("web", (digest, digest), at(n)))
        .filter(|edit| kept_hash(edit) < kept_hash(&root.statement))
        .take(ployz_core::authority::version::MAX_PRESENTED + 1)
        .collect();
    let last = u8::try_from(edits.len() + 1).unwrap();
    for (n, statement) in (2..=last).zip(edits) {
        admit_signed(
            &store,
            &who,
            n,
            vec![ployz_store::PostedVersion {
                statement,
                pin: root.pin.clone(),
                births: Default::default(),
                source: None,
            }],
        );
    }

    let claimed = store.claim(&id(last), &runner("runner-a")).unwrap();
    let versions = &claimed.ran.get(&web).unwrap().versions;
    assert!(
        versions.contains(&root.statement),
        "{} sent",
        versions.len()
    );

    let view = store
        .read(
            &who,
            &ployz_store::ParentQuery {
                environment: EnvironmentRef::default(),
                services: vec![web.clone()],
            },
        )
        .unwrap();
    assert!(
        matches!(
            view.services.get(&web),
            Some(ployz_store::Parent::Signed { statement, .. }) if *statement == root.statement
        ),
        "{view:?}"
    );
}

/// A Server's admission rides beside a version's signature. A copy of the same statement
/// kept without it, later or in the same second, never stands in for the admitted one, so
/// a Signer still holds the receipt while the Server that issued it is away.
#[test]
fn a_version_keeps_its_admission_past_a_copy_kept_without_it() {
    let (store, who) = shop();
    let web = ServiceName::parse("web").unwrap();
    let bare = posted(&store, &who, "web", P1);
    // The Store orders rows kept in one second by this hash, so the bare copy sorts first.
    let admitted = (0u8..)
        .map(|n| {
            let mut statement = bare.statement.clone();
            statement.admission =
                Some(serde_json::from_value(json!(hex::encode([n; 96]))).unwrap());
            statement
        })
        .find(|statement| kept_hash(statement) > kept_hash(&bare.statement))
        .unwrap();
    admit_signed(
        &store,
        &who,
        1,
        vec![ployz_store::PostedVersion {
            statement: admitted.clone(),
            ..bare.clone()
        }],
    );
    apply(&store, 1);
    admit_signed(&store, &who, 2, vec![bare]);

    let claimed = store.claim(&id(2), &runner("runner-a")).unwrap();
    assert_eq!(
        claimed.ran.get(&web).unwrap().versions,
        vec![admitted.clone()]
    );
    let view = store
        .read(
            &who,
            &ployz_store::ParentQuery {
                environment: EnvironmentRef::default(),
                services: vec![web.clone()],
            },
        )
        .unwrap();
    assert!(
        matches!(
            view.services.get(&web),
            Some(ployz_store::Parent::Signed { statement, .. }) if *statement == admitted
        ),
        "{view:?}"
    );
}

/// A runner keeps the receipt a Server issued for a session-signed version it runs, beside
/// the exact statement the Store holds, so a later Deployment of the version carries it
/// after its run was killed and that Server is gone. Only the runner holding the
/// Deployment keeps one, only for the version it runs, and never over a kept receipt.
#[test]
fn a_runner_keeps_the_admission_a_server_issued_for_the_version_it_runs() {
    let (store, who) = shop();
    let web = ServiceName::parse("web").unwrap();
    let receipt = |n: u8| -> ployz_core::authority::ReceiptProof {
        serde_json::from_value(json!(hex::encode([n; 96]))).unwrap()
    };
    let in_session = |mut version: ployz_store::PostedVersion| {
        let signer = ployz_core::authority::Signer::from_seed(&[6; 32]);
        let grant =
            ployz_core::authority::SessionGrant::drafted(&ployz_core::authority::SessionTerms {
                cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
                key: signer.public(),
                issued_at: ployz_core::authority::Timestamp::now(),
            });
        version.statement.session = Some(Box::new(
            ployz_core::authority::Signed::sign(&grant, &signer).unwrap(),
        ));
        version
    };
    let runs = in_session(posted(&store, &who, "web", P1));
    let other = in_session(posted(&store, &who, "web", P2));
    let with = |statement: &ployz_core::authority::Signed<_>, n| {
        let mut statement = statement.clone();
        statement.admission = Some(Box::new(receipt(n)));
        statement
    };
    // `other` is held too, from a Deployment the next one replaces before it runs.
    admit_signed(&store, &who, 4, vec![other.clone()]);
    admit_signed(&store, &who, 1, vec![runs.clone()]);
    let a = runner("runner-a");
    store.claim(&id(1), &a).unwrap();

    assert_eq!(
        code(store.keep_admitted(&id(1), &runner("runner-b"), &[with(&runs.statement, 1)])),
        RpcErrorCode::Conflict
    );
    store
        .keep_admitted(
            &id(1),
            &a,
            &[with(&runs.statement, 1), with(&other.statement, 2)],
        )
        .unwrap();
    store
        .keep_admitted(&id(1), &a, &[with(&runs.statement, 3)])
        .unwrap();
    // The run is killed here; its Deployment is applied by what the Servers reported.
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    admit_signed(&store, &who, 2, vec![runs.clone()]);

    let claimed = store.claim(&id(2), &a).unwrap();
    let versions = &claimed.ran.get(&web).unwrap().versions;
    assert_eq!(versions, &vec![with(&runs.statement, 1)]);
    assert_eq!(versions[0].body, runs.statement.body);
    assert_eq!(versions[0].signatures, runs.statement.signatures);
    admit_signed(&store, &who, 3, vec![other.clone()]);
    assert_eq!(
        store
            .claim(&id(3), &runner("runner-c"))
            .unwrap()
            .ran
            .get(&web)
            .unwrap()
            .versions,
        vec![other.statement]
    );
}

#[test]
fn a_cancelled_deployment_never_becomes_the_parent_of_an_edit() {
    let (store, who) = shop();
    let web = ServiceName::parse("web").unwrap();
    let applied = posted(&store, &who, "web", P1);
    admit_signed(&store, &who, 1, vec![applied.clone()]);
    apply(&store, 1);
    admit_signed(&store, &who, 2, vec![posted(&store, &who, "web", P2)]);
    cancel(&store, &who, 2).unwrap();

    let view = store
        .read(
            &who,
            &ployz_store::ParentQuery {
                environment: EnvironmentRef::default(),
                services: vec![web.clone()],
            },
        )
        .unwrap();
    let Some(ployz_store::Parent::Signed {
        statement, spec, ..
    }) = view.services.get(&web)
    else {
        panic!("{view:?}");
    };
    assert_eq!(statement, &applied.statement);
    assert_eq!(spec.container.image, P1);
}

#[test]
fn a_deployment_that_failed_in_a_service_never_becomes_its_parent() {
    let (store, who) = shop();
    let (web, api) = (
        ServiceName::parse("web").unwrap(),
        ServiceName::parse("api").unwrap(),
    );
    let first = [
        posted(&store, &who, "web", P1),
        posted(&store, &who, "api", P1),
    ];
    admit_signed(&store, &who, 1, first.to_vec());
    apply(&store, 1);
    let second = [
        posted(&store, &who, "web", P2),
        posted(&store, &who, "api", P2),
    ];
    admit_signed(&store, &who, 2, second.to_vec());
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome(json!({
                    "type": "failed", "completed": [operation("web")],
                    "failed": {"type": "operation", "operation": operation("api"),
                        "error": create_error()},
                    "unexecuted": []
                }))),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Failed);

    let view = store
        .read(
            &who,
            &ployz_store::ParentQuery {
                environment: EnvironmentRef::default(),
                services: vec![web.clone(), api.clone()],
            },
        )
        .unwrap();
    let parent = |service: &ServiceName| match view.services.get(service) {
        Some(ployz_store::Parent::Signed {
            statement, spec, ..
        }) => (statement.clone(), spec.container.image.clone()),
        other => panic!("{service}: {other:?}"),
    };
    assert_eq!(parent(&web), (second[0].statement.clone(), P2.to_owned()));
    assert_eq!(
        parent(&api),
        (first[1].statement.clone(), P1.to_owned()),
        "api never ran the version Deployment 2 failed to start"
    );
}

#[test]
fn a_yes_to_a_redeploy_whose_prune_target_left_queues_nothing_and_asks_again() {
    let (store, who) = shop();
    apply_both(&store, &who, 1);
    let cli = |approval, running| Trusted {
        approval,
        running,
        from_cli: true,
        ..Trusted::default()
    };
    let asked = retry_as(
        &store,
        &who,
        (2, 1),
        &cli(Approval::Required, running(&["web", "api", "extra2"])),
    )
    .unwrap_err();
    assert_eq!(effects(&asked), removes(&["extra2"]), "{asked:?}");
    // extra2 stops before the person says yes: the redeploy now prunes nothing.
    let stale = retry_as(
        &store,
        &who,
        (2, 1),
        &cli(approved(&asked), running(&["web", "api"])),
    )
    .unwrap_err();
    assert_eq!(stale.code.as_str(), "approval_required", "{stale:?}");
    assert_eq!(stale.message, "A human must approve this redeploy first.");
    assert_eq!(stale.details["effects"], json!([]));
    assert!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
            .is_err()
    );
    let fresh = cli(approved(&stale), running(&["web", "api"]));
    assert!(retry_as(&store, &who, (2, 1), &fresh).unwrap().prune);
}

#[test]
fn a_yes_to_cancel_one_deployment_cancels_no_other() {
    let (store, system) = shop();
    let (grace, linus) = (as_person(&system, "grace"), as_person(&system, "linus"));
    let cancel_as = |n: u8, trusted: &Trusted| {
        store.write_trusted(&linus, &Cancel { deployment: id(n) }, trusted)
    };
    deploy_trusted(
        &store,
        &grace,
        1,
        &admin(Approval::NotRequired, Asks::Destroys),
    )
    .unwrap();
    let unrelated = Approval::Approved(ApprovalDigest::parse("0:0000000000000000").unwrap());
    let asked = cancel_as(1, &member(unrelated, Asks::Destroys)).unwrap_err();
    assert_eq!(asked.code.as_str(), "approval_required", "{asked:?}");
    assert_eq!(status(&store, &system, 1), DeploymentStatus::Queued);
    deploy_trusted(
        &store,
        &linus,
        2,
        &signed_in("u-linus", admin(Approval::NotRequired, Asks::Destroys)),
    )
    .unwrap();
    let mine = |approval| signed_in("u-linus", member(approval, Asks::Destroys));
    let stale = cancel_as(2, &mine(approved(&asked))).unwrap_err();
    assert_eq!(stale.code.as_str(), "approval_required", "{stale:?}");
    assert_ne!(stale.details["approval"], asked.details["approval"]);
    assert_eq!(status(&store, &system, 2), DeploymentStatus::Queued);
    let cancelled = cancel_as(2, &mine(Approval::Required)).unwrap();
    assert_eq!(cancelled.status, DeploymentStatus::Cancelled);
}

const RESTORED: &str = "00000000-0000-4000-8000-000000000006";

/// Stage `restored`, a new Volume restored from `data`'s point taken at `at` seconds, as
/// staging a restore does: its storage is fixed from the start.
fn stage_restore(store: &ConfigStore, who: &Actor, at: u64) {
    store
        .write(
            who,
            &ployz_store::CreateVolume {
                id: ployz_store::VolumeId::parse(RESTORED).unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("restored").unwrap(),
                storage: ployz_core::config::VolumeKind::Docker {},
                shared_writes: false,
                storage_locked: true,
                restored_from: Some(ployz_core::config::RestoredFrom {
                    volume: DATA.to_owned(),
                    at,
                    moved: None,
                    birth: None,
                    took_over_mounts: false,
                    backup: None,
                    trash: None,
                }),
                mounts: Vec::new(),
            },
        )
        .unwrap();
}

/// A person's Copy of `data`'s point taken at `taken` seconds into `restored`, with a birth
/// whose nonce is `nonce`, as step 0 of a bundle the person signed.
fn copy_into_restored(
    store: &ConfigStore,
    who: &Actor,
    taken: u64,
    nonce: u8,
) -> ployz_core::authority::Signed<ployz_core::authority::CopyStep> {
    copy_in_bundle(store, who, (taken, nonce), true)
}

/// [`copy_into_restored`], in a bundle the person signed when `signed`, and otherwise in
/// the same bundle carrying no signature and no passkey's answer.
fn copy_in_bundle(
    store: &ConfigStore,
    who: &Actor,
    (taken, nonce): (u64, u8),
    signed: bool,
) -> ployz_core::authority::Signed<ployz_core::authority::CopyStep> {
    use ployz_core::authority::{
        ProposalApproval, ProposalStep, Signed, StepDigest, StepKind, Timestamp,
    };
    let (step, signer) = copy_step(store, who, taken, nonce);
    let unsigned = Signed::unsigned(&step).unwrap();
    let plan = ProposalApproval {
        cluster: step.cluster,
        environment: step.namespace.clone(),
        operation: step.proposal.operation,
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Copy,
            digest: StepDigest::of(&unsigned.body),
        }],
        issued_at: Timestamp::now(),
        expires_at: Timestamp::now().plus(600_000),
        signer: step.signer,
    };
    let bundle = if signed {
        Signed::sign(&plan, &signer).unwrap()
    } else {
        Signed::unsigned(&plan).unwrap()
    };
    Signed::proposed(&step, bundle).unwrap()
}

/// The Copy [`copy_into_restored`] makes, signed alone, as no Server takes it.
fn copy_alone(
    store: &ConfigStore,
    who: &Actor,
    taken: u64,
    nonce: u8,
) -> ployz_core::authority::Signed<ployz_core::authority::CopyStep> {
    let (step, signer) = copy_step(store, who, taken, nonce);
    ployz_core::authority::Signed::sign(&step, &signer).unwrap()
}

fn copy_step(
    store: &ConfigStore,
    who: &Actor,
    taken: u64,
    nonce: u8,
) -> (
    ployz_core::authority::CopyStep,
    ployz_core::authority::Signer,
) {
    use ployz_core::authority::{CopyStep, ProposalRef, Signer, SignerKey, Timestamp};
    use ployz_core::{
        BirthNonce, DockerVolumeName, MachineId, OperationId, SealingPublicKey, SnapshotGuid,
        VolumeBirth, VolumeOrigin,
    };
    let namespace = plan_at(store, who, EnvironmentRef::default()).namespace;
    let physical =
        |resource: &str| namespace.volume_name(&DockerVolumeName::for_resource(resource).unwrap());
    let signer = Signer::from_seed(&[1; 32]);
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let step = CopyStep {
        cluster: SealingPublicKey::from_bytes([5; 32]),
        namespace: namespace.clone(),
        proposal: ProposalRef {
            operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
            index: 0,
        },
        signer: SignerKey::Device(signer.public().into()),
        machine,
        source: physical(DATA),
        origin: VolumeOrigin::legacy(&physical(DATA)),
        point: SnapshotGuid::new(42),
        taken_at: Timestamp::from_millis(taken * 1000).unwrap(),
        into: physical(RESTORED),
        birth: VolumeBirth {
            namespace,
            name: "restored".to_owned(),
            made_at: Timestamp::now(),
            nonce: BirthNonce::from_bytes([nonce; 16]),
            adopts: None,
            first_on: Some(machine),
            restored: true,
        },
        backup: None,
    };
    (step, signer)
}

fn admit_copies(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    copies: Vec<ployz_core::authority::Signed<ployz_core::authority::CopyStep>>,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Deploy(Deploy {
            id: id(n),
            environment: EnvironmentRef::default(),
            services: Vec::new(),
            version: None,
            upload: None,
            accept_volume_loss: Vec::new(),
            message: None,
            prune: false,
            no_prune: false,
            versions: Vec::new(),
            copies,
            recreate: Vec::new(),
            rule: None,
            at: Default::default(),
            selected: Vec::new(),
        }),
        &Trusted::default(),
    )
}

/// A staged restore's storage is fixed, yet nothing holds its data: the Copy a person
/// approved for exactly that restore records its birth with no Version mounting it, once.
/// A Copy of another point, or a second birth for the same Volume, is refused.
#[test]
fn a_copy_records_the_birth_of_the_restore_it_matches_and_only_that_one() {
    let (store, who) = shop();
    data_volume(&store, &who);
    stage_restore(&store, &who, 1_700_000_000);

    // Refused, it records nothing: the matching Copy's other birth is admitted after it.
    let other_point = copy_into_restored(&store, &who, 1_700_000_001, 9);
    assert_eq!(
        code(admit_copies(&store, &who, 1, vec![other_point])),
        RpcErrorCode::InvalidArgument
    );

    let copy = copy_into_restored(&store, &who, 1_700_000_000, 3);
    admit_copies(&store, &who, 1, vec![copy.clone()]).unwrap();
    // The same Copy again, as a retry sends it, is admitted.
    admit_copies(&store, &who, 2, vec![copy]).unwrap();
    let another = copy_into_restored(&store, &who, 1_700_000_000, 4);
    assert_eq!(
        code(admit_copies(&store, &who, 3, vec![another])),
        RpcErrorCode::Conflict
    );
}

/// A Copy signed alone is no step of any approval, and no Server takes it: refused, it
/// claims no birth, so the restore the person approved in a bundle is admitted after it.
#[test]
fn a_copy_outside_an_approval_claims_no_birth_before_the_approved_one() {
    let (store, who) = shop();
    data_volume(&store, &who);
    stage_restore(&store, &who, 1_700_000_000);

    let alone = copy_alone(&store, &who, 1_700_000_000, 9);
    assert_eq!(
        code(admit_copies(&store, &who, 1, vec![alone])),
        RpcErrorCode::InvalidArgument
    );

    let approved = copy_into_restored(&store, &who, 1_700_000_000, 3);
    admit_copies(&store, &who, 1, vec![approved]).unwrap();
}

/// A Copy in a bundle nobody signed, an approval left unfinished, is refused as no Server
/// takes it, and claims no birth: the signed restore with another birth is admitted after.
#[test]
fn a_copy_in_an_unsigned_approval_claims_no_birth_before_the_signed_one() {
    let (store, who) = shop();
    data_volume(&store, &who);
    stage_restore(&store, &who, 1_700_000_000);

    let unsigned = copy_in_bundle(&store, &who, (1_700_000_000, 9), false);
    assert_eq!(
        code(admit_copies(&store, &who, 1, vec![unsigned])),
        RpcErrorCode::InvalidArgument
    );

    let approved = copy_into_restored(&store, &who, 1_700_000_000, 3);
    admit_copies(&store, &who, 1, vec![approved]).unwrap();
}

/// Two Copies into one Volume in one Deploy: the same birth twice is one birth, and two
/// births conflict as they would across Deploys.
#[test]
fn a_deploy_restoring_one_volume_twice_replays_its_birth_or_conflicts() {
    let (store, who) = shop();
    data_volume(&store, &who);
    stage_restore(&store, &who, 1_700_000_000);
    let copy = copy_into_restored(&store, &who, 1_700_000_000, 3);
    let other = copy_into_restored(&store, &who, 1_700_000_000, 4);

    let conflict = admit_copies(&store, &who, 1, vec![copy.clone(), other]).unwrap_err();
    assert_eq!(conflict.code, RpcErrorCode::Conflict, "{conflict:?}");
    assert!(
        conflict.message.contains("already made"),
        "the second birth conflicts with the first, not with the row: {conflict:?}"
    );
    admit_copies(&store, &who, 1, vec![copy.clone(), copy]).unwrap();
}

#[test]
fn history_keeps_live_until_a_deployment_that_confirmed_every_service_applied() {
    let (store, who) = shop();
    let first = save(&store, &who);
    apply_both_with_switch(&store, &who, 1, Some(1));
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(
            &id(2),
            &a,
            RunEvidence::Confirmed(vec![
                ServiceName::parse("web").unwrap(),
                ServiceName::parse("api").unwrap(),
            ]),
        )
        .unwrap();
    assert_eq!(
        marks(&store, &who).0,
        Some(first),
        "a step still to come, such as a Volume deletion, can fail it"
    );
    let failed = RunEvidence::Executed {
        progress: Vec::new(),
        outcome: Box::new(outcome(json!({
            "type": "failed", "completed": [operation("web")],
            "failed": {"type": "operation", "operation": operation("api"), "error": {"type": "cancelled"}},
            "unexecuted": []
        }))),
        removed: Vec::new(),
    };
    store.record(&id(2), &a, failed).unwrap();
    assert_eq!(
        marks(&store, &who).0,
        Some(first),
        "Live never moved, so it never moves back"
    );
}

#[test]
fn history_keeps_live_while_a_deployment_that_changes_no_service_runs() {
    let (store, who) = shop();
    let first = save(&store, &who);
    apply_both_with_switch(&store, &who, 1, Some(1));
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    let a = runner("runner-a");
    store.claim(&id(2), &a).unwrap();
    store
        .record(&id(2), &a, RunEvidence::Prepared(preview(&[])))
        .unwrap();
    store
        .record(&id(2), &a, RunEvidence::Confirmed(Vec::new()))
        .unwrap();
    assert_eq!(status(&store, &who, 2), DeploymentStatus::Running);
    assert_eq!(marks(&store, &who).0, Some(first));
}

/// A Service's name, whether Applied State holds it, and what a Deployment in flight
/// does to it.
type Listed = (String, bool, Option<(RolloutStage, RolloutEffect)>);

fn rollouts(store: &ConfigStore, who: &Actor) -> Vec<Listed> {
    store
        .read(who, &ServicesQuery::default())
        .unwrap()
        .services
        .into_iter()
        .map(|listing| {
            (
                listing.service.name.to_string(),
                listing.applied,
                listing
                    .rollout
                    .map(|rollout| (rollout.stage, rollout.effect)),
            )
        })
        .collect()
}

#[test]
fn a_first_deploy_says_it_starts_each_service_from_queued_until_applied() {
    use RolloutEffect::Starts;
    use RolloutStage::{Queued, Running};
    let (store, who) = shop();
    let a = runner("runner-a");
    let never = |rollout| {
        vec![
            ("api".to_owned(), false, rollout),
            ("web".to_owned(), false, rollout),
        ]
    };
    assert_eq!(rollouts(&store, &who), never(None));

    // Admitted, nothing is staged any more, yet nothing runs: it waits to start them.
    admit(&store, &who, 1, &[], None).unwrap();
    assert!(changed(&store, &who).is_empty());
    assert_eq!(rollouts(&store, &who), never(Some((Queued, Starts))));

    // Claimed, it starts them, from the nodes it was admitted with and before any plan.
    let claimed = store.claim(&id(1), &a).unwrap();
    assert_eq!(rollouts(&store, &who), never(Some((Running, Starts))));
    let web = store
        .read(&who, &ServicesQuery::default())
        .unwrap()
        .services
        .into_iter()
        .find(|listing| listing.service.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        web.rollout.unwrap().started_at,
        claimed.deployment.started_at
    );

    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();
    assert_eq!(
        rollouts(&store, &who),
        [
            ("api".to_owned(), true, None),
            ("web".to_owned(), true, None)
        ]
    );
}

#[test]
fn a_deploy_restarts_only_the_services_it_changes() {
    use RolloutEffect::Restarts;
    use RolloutStage::{Queued, Running};
    let (store, who) = shop();
    let a = runner("runner-a");
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &a).unwrap();
    store
        .record(&id(1), &a, RunEvidence::Prepared(preview(&["web", "api"])))
        .unwrap();
    store
        .record(&id(1), &a, succeeded(&["web", "api"]))
        .unwrap();

    // A full Deploy ships both, but api runs as Applied State holds it.
    set_replicas(&store, &who, "web", 3);
    admit(&store, &who, 2, &[], None).unwrap();
    assert_eq!(
        rollouts(&store, &who),
        [
            ("api".to_owned(), true, None),
            ("web".to_owned(), true, Some((Queued, Restarts)))
        ]
    );
    store.claim(&id(2), &a).unwrap();
    assert_eq!(
        rollouts(&store, &who)[1],
        ("web".to_owned(), true, Some((Running, Restarts)))
    );
}

/// A staged move whose approval made its new Volume an ordinary new one can't move. Discarding
/// the staged move and staging it again gives a Volume no birth was recorded for, so the
/// next approval signs it as the move.
#[test]
fn a_move_signed_as_a_new_volume_is_redone_by_discarding_it_and_staging_it_again() {
    const FIRST: &str = "00000000-0000-4000-8000-000000000019";
    const AGAIN: &str = "00000000-0000-4000-8000-000000000029";
    let (store, who) = shop();
    data_volume(&store, &who);
    admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
    apply(&store, 1);
    let stage = |id: &str| {
        store
            .write(
                &who,
                &ployz_store::StageMove {
                    id: ployz_store::VolumeId::parse(id).unwrap(),
                    environment: EnvironmentRef::default(),
                    service: ServiceName::parse("web").unwrap(),
                    volume: None,
                    to: ployz_core::MachineId::parse("b".repeat(32)).unwrap(),
                    name: None,
                    max_downtime_secs: None,
                    keep_mirror: true,
                },
            )
            .unwrap();
    };
    let planned = |id: &str| {
        let declared = ployz_core::DockerVolumeName::for_resource(id).unwrap();
        plan_at(&store, &who, EnvironmentRef::default()).volumes[&declared].clone()
    };
    stage(FIRST);
    admit_signed(
        &store,
        &who,
        2,
        vec![signed_web_moving(&store, &who, false)],
    );
    assert!(!planned(FIRST).unborn, "the approval recorded its birth");

    store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: None,
                version: None,
            },
        )
        .unwrap();
    stage(AGAIN);
    let again = planned(AGAIN);
    assert!(again.unborn && again.moved, "{again:?}");
}

fn stage_web_move(store: &ConfigStore, who: &Actor, id: &str) -> ployz_core::DockerVolumeName {
    store
        .write(
            who,
            &ployz_store::StageMove {
                id: ployz_store::VolumeId::parse(id).unwrap(),
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                volume: None,
                to: ployz_core::MachineId::parse("b".repeat(32)).unwrap(),
                name: None,
                max_downtime_secs: None,
                keep_mirror: true,
            },
        )
        .unwrap();
    ployz_core::DockerVolumeName::for_resource(id).unwrap()
}

fn forget(store: &ConfigStore, who: &Actor) {
    store
        .system(
            &who.organization,
            &ployz_store::SystemEvent::ClusterForgotten,
            &Trusted::default(),
        )
        .unwrap();
}

#[test]
fn a_move_with_nothing_left_after_a_forget_is_born_new() {
    let (store, who) = shop();
    data_volume(&store, &who);
    admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
    apply(&store, 1);
    let moved = stage_web_move(&store, &who, "00000000-0000-4000-8000-000000000019");
    set(&store, &who, "api.mounts.data", json!("/srv"));
    let planned = || plan_at(&store, &who, EnvironmentRef::default()).volumes[&moved].clone();
    assert!(planned().unborn && planned().moved, "{:?}", planned());

    forget(&store, &who);
    let after = planned();
    assert!(after.unborn && !after.moved, "{after:?}");
    admit_signed(&store, &who, 2, signed(&store, &who, true, &["web", "api"]));
    assert!(!planned().moved, "{:?}", planned());
    assert!(apply(&store, 2).moves.is_empty());
}

#[test]
fn a_move_staged_before_a_forget_stays_forgotten_once_its_old_volume_deploys_again() {
    let (store, who) = shop();
    data_volume(&store, &who);
    admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
    apply(&store, 1);
    let moved = stage_web_move(&store, &who, "00000000-0000-4000-8000-000000000019");
    set(&store, &who, "api.mounts.data", json!("/srv"));
    forget(&store, &who);
    let planned = || plan_at(&store, &who, EnvironmentRef::default()).volumes[&moved].clone();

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
                versions: signed(&store, &who, true, &["api"]),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted::default(),
        )
        .unwrap();
    apply(&store, 2);
    assert!(planned().unborn && !planned().moved, "{:?}", planned());
    admit_signed(&store, &who, 3, signed(&store, &who, true, &["web"]));
    assert!(apply(&store, 3).moves.is_empty());
}

#[test]
fn a_restored_environment_moves_again_only_a_move_that_never_landed() {
    for (case, landed, deleted_on, moves) in [
        ("landed", true, &["b"][..], 0),
        (
            "landed beside a mirror on its source",
            true,
            &["a", "b"][..],
            1,
        ),
        ("landed, then moved on with no mirror", true, &["c"][..], 1),
        (
            "landed, then moved on beside a mirror",
            true,
            &["b", "c"][..],
            1,
        ),
        ("only staged", false, &["b"][..], 1),
    ] {
        let (store, who) = shop();
        data_volume(&store, &who);
        admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
        apply(&store, 1);
        let moved = stage_web_move(&store, &who, "00000000-0000-4000-8000-000000000019");
        if landed {
            admit_signed(
                &store,
                &who,
                2,
                vec![signed_web_moving(&store, &who, false)],
            );
            assert_eq!(apply(&store, 2).moves.len(), 1, "{case}");
        }
        remove_and_restore(
            &store,
            &who,
            &[DATA, "00000000-0000-4000-8000-000000000019"],
            &deleted_on
                .iter()
                .map(|machine| ("00000000-0000-4000-8000-000000000019", machine.repeat(32)))
                .collect::<Vec<_>>(),
        );

        let intent = claim_redeploy(&store, &who, 3);
        assert_eq!(intent.moves.len(), moves, "{case}: {:?}", intent.moves);
        assert!(
            intent.first_copies.iter().any(|(name, machine)| {
                name.as_str().ends_with(moved.as_str()) && machine.as_str() == "b".repeat(32)
            }),
            "{case}: {:?}",
            intent.first_copies
        );
    }
}

fn remove_and_restore(store: &ConfigStore, who: &Actor, volumes: &[&str], held: &[(&str, String)]) {
    let shop = ProjectName::parse("shop").unwrap();
    let production = ployz_store::EnvironmentName::parse("production").unwrap();
    store
        .write(
            who,
            &ployz_store::CreateEnvironment {
                id: EnvironmentId::parse("00000000-0000-4000-8000-000000000208").unwrap(),
                project: None,
                name: ployz_store::EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    let default = |environment: &str| {
        store
            .write(
                who,
                &ployz_store::SetDefaultEnvironment {
                    environment: EnvironmentRef {
                        project: Some(shop.clone()),
                        environment: Some(
                            ployz_store::EnvironmentName::parse(environment).unwrap(),
                        ),
                    },
                },
            )
            .unwrap();
    };
    default("staging");
    let trusted = Trusted {
        trash: Some(3600),
        volumes: Some(ployz_store::VolumeObservation {
            sought: volumes
                .iter()
                .map(|volume| {
                    ployz_core::DockerVolumeName::parse(format!("shop-production_vol-{volume}"))
                        .unwrap()
                })
                .collect(),
            held: held
                .iter()
                .map(|(volume, machine)| ployz_core::DockerVolumeId {
                    machine_id: machine.parse().unwrap(),
                    name: ployz_core::DockerVolumeName::parse(format!(
                        "shop-production_vol-{volume}"
                    ))
                    .unwrap(),
                })
                .collect(),
            unanswered: Vec::new(),
            failure: None,
        }),
        ..Trusted::default()
    };
    let remove = ployz_store::Remove {
        project: shop.clone(),
        environment: Some(production.clone()),
        version: None,
        accept_volume_loss: std::collections::BTreeMap::new(),
        every_copy: std::collections::BTreeMap::new(),
    };
    let removal = match store.write_trusted(who, &remove, &trusted) {
        Err(refused) if refused.code == RpcErrorCode::ConfirmationRequired => {
            let version = refused.details["version"].as_str().unwrap().to_owned();
            store.write_trusted(
                who,
                &ployz_store::Remove {
                    version: Some(version),
                    accept_volume_loss: serde_json::from_value(refused.details["accept"].clone())
                        .unwrap(),
                    ..remove
                },
                &trusted,
            )
        }
        sent => sent,
    }
    .unwrap();
    let ployz_store::Removal::Removing { left, .. } = removal else {
        panic!("{removal:?}");
    };
    let taking = left[0].deployment.as_ref().unwrap().id.clone();
    let a = runner("runner-a");
    store.claim(&taking, &a).unwrap();
    store
        .record(&taking, &a, RunEvidence::Prepared(preview(&["web"])))
        .unwrap();
    store.record(&taking, &a, succeeded(&["web"])).unwrap();
    store
        .write(
            who,
            &ployz_store::CancelRemoval {
                project: shop.clone(),
                environment: Some(production),
            },
        )
        .unwrap();
    default("production");
}

fn claim_redeploy(store: &ConfigStore, who: &Actor, n: u8) -> ployz_core::DeployIntent {
    admit_signed(store, who, n, signed(store, who, false, &["web"]));
    store.claim(&id(n), &runner("runner-a")).unwrap().intent
}

#[test]
fn a_move_staged_with_no_forget_still_moves() {
    let (store, who) = shop();
    data_volume(&store, &who);
    admit_signed(&store, &who, 1, vec![signed_web(&store, &who)]);
    apply(&store, 1);
    let moved = stage_web_move(&store, &who, "00000000-0000-4000-8000-000000000019");
    let planned = plan_at(&store, &who, EnvironmentRef::default()).volumes[&moved].clone();
    assert!(planned.unborn && planned.moved, "{planned:?}");
    admit_signed(
        &store,
        &who,
        2,
        vec![signed_web_moving(&store, &who, false)],
    );
    assert_eq!(apply(&store, 2).moves.len(), 1);
}

fn web_data_birth(store: &ConfigStore, who: &Actor) -> Option<ployz_core::VolumeBirth> {
    let web = plan_at(store, who, EnvironmentRef::default())
        .target
        .unwrap()
        .into_iter()
        .find(|spec| spec.name.as_str() == "web")
        .unwrap();
    data_birth(&web)
}

fn restored(store: &ConfigStore, who: &Actor, birth: &ployz_core::VolumeBirth) {
    store
        .system(
            &who.organization,
            &ployz_store::SystemEvent::VolumeRestored(ployz_store::VolumeRestored {
                environment: EnvironmentId::parse(ENVIRONMENT).unwrap(),
                volume: ployz_store::VolumeId::parse(DATA).unwrap(),
                origin: ployz_core::VolumeOrigin::of(birth).unwrap(),
            }),
            &Trusted::default(),
        )
        .unwrap();
}

#[test]
fn a_restore_after_a_forget_takes_back_the_birth_its_copy_carries() {
    let (store, who) = shop();
    data_volume(&store, &who);
    let declared = ployz_core::DockerVolumeName::for_resource(DATA).unwrap();
    let first = signed_web(&store, &who);
    let old = first.births[&declared].clone();
    admit_signed(&store, &who, 1, vec![first]);
    apply(&store, 1);

    forget(&store, &who);
    let planned = || plan_at(&store, &who, EnvironmentRef::default()).volumes[&declared].clone();
    assert!(planned().unborn, "{:?}", planned());
    let again = signed_web(&store, &who);
    let fresh = again.births[&declared].clone();
    assert_ne!(fresh, old);
    admit_signed(&store, &who, 2, vec![again]);
    assert_eq!(web_data_birth(&store, &who), Some(fresh.clone()));

    restored(&store, &who, &fresh);
    assert_eq!(web_data_birth(&store, &who), Some(fresh));
    restored(&store, &who, &old);
    assert_eq!(web_data_birth(&store, &who), Some(old));
    assert!(!planned().unborn, "{:?}", planned());
}

#[test]
fn a_restore_after_a_forget_keeps_the_birth_of_a_renamed_environment() {
    let (store, who) = shop();
    data_volume(&store, &who);
    let declared = ployz_core::DockerVolumeName::for_resource(DATA).unwrap();
    let first = signed_web(&store, &who);
    let old = first.births[&declared].clone();
    admit_signed(&store, &who, 1, vec![first]);
    apply(&store, 1);

    forget(&store, &who);
    store
        .write(
            &who,
            &ployz_store::RenameProject {
                project: ProjectName::parse("shop").unwrap(),
                name: ProjectName::parse("store").unwrap(),
            },
        )
        .unwrap();
    let again = signed_web(&store, &who);
    let fresh = again.births[&declared].clone();
    assert_eq!(fresh.namespace.as_str(), "store-production");
    admit_signed(&store, &who, 2, vec![again]);

    restored(&store, &who, &old);
    assert_eq!(web_data_birth(&store, &who), Some(fresh));
}
