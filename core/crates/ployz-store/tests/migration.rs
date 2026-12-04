//! Store migrations from the schema before them, on SQLite and on Postgres (see
//! `backend`): a database is written through the Store, put back to the older
//! schema by hand, and opened again.

use ployz_core::ServiceName;
use ployz_store::{
    Actor, Change, ConfigStore, CreateEnvironment, CreateProject, CreateService, Edit,
    EnvironmentId, EnvironmentName, EnvironmentRef, OrganizationId, ProjectId, ProjectName,
    ServiceLineageId, SettingPath, SyncQuery,
};
use serde_json::{Value, json};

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

fn set(store: &ConfigStore, who: &Actor, environment: &str, changes: &[(&str, Value)]) {
    store
        .write(
            who,
            &Edit {
                environment: at(environment),
                expect: None,
                changes: changes
                    .iter()
                    .map(|(path, value)| Change::Set {
                        path: SettingPath::parse(path).unwrap(),
                        value: value.clone(),
                    })
                    .collect(),
            },
        )
        .unwrap();
}

fn run(url: &str, script: &str) {
    match url.strip_prefix("sqlite:") {
        Some(path) => rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch(script)
            .unwrap(),
        None => postgres::Client::connect(url, postgres::NoTls)
            .unwrap()
            .batch_execute(script)
            .unwrap(),
    }
}

#[test]
fn a_legacy_configs_service_can_be_renamed_without_losing_data_or_references() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    let store = ConfigStore::open(&url, backend::key()).unwrap();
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
    for (n, name) in [(3, "web"), (4, "worker")] {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(uuid(n)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    image: Some("nginx:1".into()),
                    template: None,
                },
            )
            .unwrap();
    }
    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("worker.env.SERVER").unwrap(),
                    value: json!("${{ web.PLOYZ_PRIVATE_DOMAIN }}"),
                }],
            },
        )
        .unwrap();
    drop(store);
    // An older Store admitted this name; only the display slug changes in its persisted document.
    run(
        &url,
        r#"UPDATE config_environment SET working = replace(working, '"slug":"web"', '"slug":"configs"')"#,
    );
    let store = ConfigStore::open(&url, backend::key()).unwrap();
    let inspect = |name: &str| {
        store
            .read(
                &who,
                &ployz_store::ServiceQuery {
                    environment: EnvironmentRef::default(),
                    service: ServiceName::parse(name).unwrap(),
                },
            )
            .unwrap()
    };
    let before = inspect("configs");
    let mut worker = inspect("worker");
    store
        .write(
            &who,
            &ployz_store::RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("configs").unwrap(),
                name: ServiceName::parse("settings-service").unwrap(),
            },
        )
        .unwrap();
    let after = inspect("settings-service");
    assert_eq!(after.service.service.id, before.service.service.id);
    assert_eq!(
        after.service.service.private_dns,
        before.service.service.private_dns
    );
    assert_eq!(after.values, before.values);
    worker.values.insert(
        "env".into(),
        json!({ "SERVER": "${{ settings-service.PLOYZ_PRIVATE_DOMAIN }}" }),
    );
    assert_eq!(inspect("worker").values, worker.values);
}

/// Every row `sql` selects at `url`, each column as text (`NULL` for none).
fn select(url: &str, sql: &str) -> Vec<Vec<String>> {
    match url.strip_prefix("sqlite:") {
        Some(path) => {
            let connection = rusqlite::Connection::open(path).unwrap();
            let mut statement = connection.prepare(sql).unwrap();
            let columns = statement.column_count();
            statement
                .query_map([], |row| {
                    (0..columns)
                        .map(|index| {
                            row.get::<_, Option<String>>(index)
                                .map(|cell| cell.unwrap_or_else(|| "NULL".into()))
                        })
                        .collect()
                })
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }
        None => postgres::Client::connect(url, postgres::NoTls)
            .unwrap()
            .query(sql, &[])
            .unwrap()
            .iter()
            .map(|row| {
                (0..row.len())
                    .map(|index| {
                        row.get::<_, Option<String>>(index)
                            .unwrap_or_else(|| "NULL".into())
                    })
                    .collect()
            })
            .collect(),
    }
}

/// The schema as it was before `0015_sealed_variable`: no ledger of seals.
const BEFORE_SEALED_LEDGER: &str = "
    DROP TABLE config_sealed_variable;
    DELETE FROM config_migration WHERE name = '0015_sealed_variable';
";

#[test]
fn a_seal_only_working_state_held_at_upgrade_keeps_history_from_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    {
        let store = ConfigStore::open(&url, backend::key()).unwrap();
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
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(uuid(3)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("web").unwrap(),
                    image: Some("web:1".into()),
                    template: None,
                },
            )
            .unwrap();
        set(
            &store,
            &who,
            "production",
            &[("web.env.TOKEN", json!("plain-value"))],
        );
        publish(&store, &who);
        set(
            &store,
            &who,
            "production",
            &[(
                "web.env.TOKEN",
                backend::sealed_secret(&uuid(2), &uuid(3), "TOKEN", 1),
            )],
        );
    }
    run(&url, BEFORE_SEALED_LEDGER);
    let store = ConfigStore::open(&url, backend::key()).unwrap();
    store
        .write(
            &who,
            &Edit {
                environment: at("production"),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse("web.env.TOKEN").unwrap(),
                }],
            },
        )
        .unwrap();
    publish(&store, &who);
    let restore = store.read(
        &who,
        &ployz_store::HistoryPreviewQuery {
            environment: at("production"),
            revision: ployz_store::Revision(1),
            action: ployz_store::HistoryAction::Restore,
            change: None,
        },
    );
    match restore {
        Err(error) => assert_eq!(error.message, "TOKEN was sealed. Set it again."),
        Ok(preview) => assert!(
            !serde_json::to_string(&preview)
                .unwrap()
                .contains("plain-value"),
            "Restoring the plain revision brought back the value sealed at upgrade"
        ),
    }
}

/// Project shop, its production holding Service web.
fn shop_at(url: &str) -> (ConfigStore, Actor) {
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    let store = ConfigStore::open(url, backend::key()).unwrap();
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
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(3)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("web:1".into()),
                template: None,
            },
        )
        .unwrap();
    (store, who)
}

fn unset(store: &ConfigStore, who: &Actor, path: &str) {
    store
        .write(
            who,
            &Edit {
                environment: at("production"),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse(path).unwrap(),
                }],
            },
        )
        .unwrap();
}

/// TOKEN sealed in production's web under a new variable ID: the Save seals what
/// History holds of the TOKEN before it by key, under that variable's own ID.
fn seal_token_again(store: &ConfigStore, who: &Actor) {
    unset(store, who, "web.env.TOKEN");
    set(
        store,
        who,
        "production",
        &[(
            "web.env.TOKEN",
            backend::sealed_secret(&uuid(2), &uuid(3), "TOKEN", 1),
        )],
    );
    publish(store, who);
}

/// [`shop_at`], with web holding TOKEN plain at revision 1, then sealed under a new
/// variable ID at revision 2, which seals revision 1's TOKEN by key.
fn sealed_by_key(url: &str) -> ConfigStore {
    let (store, who) = shop_at(url);
    set(
        &store,
        &who,
        "production",
        &[("web.env.TOKEN", json!("plain-value"))],
    );
    publish(&store, &who);
    seal_token_again(&store, &who);
    store
}

/// A scrub that seals an earlier version's variable by key, under that variable's
/// own ID, records the seal: the ledger alone answers whether it was ever sealed.
#[test]
fn a_seal_a_scrub_writes_into_history_is_in_the_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let _store = sealed_by_key(&url);
    assert_eq!(backend::unrecorded_seals(&url), Vec::<Vec<String>>::new());
}

/// A database whose saves hold seals the ledger lacks, as one an older Store wrote,
/// has every one of them in the ledger once `0033_record_saved_seals` runs.
#[test]
fn every_seal_a_save_holds_is_in_the_ledger_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    drop(sealed_by_key(&url));
    run(
        &url,
        "DELETE FROM config_sealed_variable;
         DELETE FROM config_migration WHERE name = '0033_record_saved_seals';",
    );
    assert_ne!(backend::unrecorded_seals(&url), Vec::<Vec<String>>::new());
    drop(ConfigStore::open(&url, backend::key()).unwrap());
    assert_eq!(backend::unrecorded_seals(&url), Vec::<Vec<String>>::new());
}

/// Seals a Store from before 0033 saved without recording them after 0033 ran are
/// in the ledger once `0038_record_late_saved_seals` runs.
#[test]
fn a_seal_a_store_from_before_0033_saved_after_it_is_in_the_ledger_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    drop(sealed_by_key(&url));
    run(
        &url,
        "DELETE FROM config_sealed_variable;
         DELETE FROM config_migration WHERE name = '0038_record_late_saved_seals';",
    );
    assert_ne!(backend::unrecorded_seals(&url), Vec::<Vec<String>>::new());
    drop(ConfigStore::open(&url, backend::key()).unwrap());
    assert_eq!(backend::unrecorded_seals(&url), Vec::<Vec<String>>::new());
}

/// A Store from before 0033, still running beside one that migrated their shared
/// database, seals a value by key without recording it. A plain copy a Deployment
/// kept still leaves History when that Deployment ends: the saves are read too.
#[test]
fn a_seal_a_store_from_before_0033_left_unrecorded_still_scrubs_history() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_at(&url);
    set(
        &store,
        &who,
        "production",
        &[("web.env.TOKEN", json!("plain-private"))],
    );
    publish(&store, &who);
    set(
        &store,
        &who,
        "production",
        &[("web.env.OTHER", json!("other"))],
    );
    let queued = backend::admit(&store, &who, "production", 1);
    seal_token_again(&store, &who);
    assert_eq!(backend::unrecorded_seals(&url), Vec::<Vec<String>>::new());
    // The older Store records only what Working State holds: TOKEN's newest ID.
    let working: ployz_core::config::SavedEnvironmentIntent = serde_json::from_str(
        &select(&url, "SELECT working FROM config_environment")
            .concat()
            .concat(),
    )
    .unwrap();
    let token = working
        .services
        .iter()
        .flat_map(|service| &service.variables)
        .find(|variable| variable.key == "TOKEN")
        .unwrap();
    run(
        &url,
        &format!(
            "DELETE FROM config_sealed_variable WHERE variable_id <> '{}';",
            token.id
        ),
    );
    assert_eq!(backend::unrecorded_seals(&url).len(), 1);
    unset(&store, &who, "web.env.TOKEN");
    set(
        &store,
        &who,
        "production",
        &[("web.env.TOKEN", json!("plain-again"))],
    );
    publish(&store, &who);
    assert!(backend::tables_holding(&url, "plain-private").contains(&"config_saved".to_owned()));

    backend::run(&store, &queued);
    assert!(!backend::tables_holding(&url, "plain-private").contains(&"config_saved".to_owned()));
}

#[test]
fn a_push_held_for_ci_lives_on_its_deployment_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    drop(ConfigStore::open(&url, backend::key()).unwrap());
    let (tables, columns, indexes, required) = if url.starts_with("sqlite:") {
        (
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'config_%'",
            "SELECT name FROM pragma_table_info('config_deployment') WHERE name LIKE 'push_%'",
            "SELECT name FROM sqlite_master WHERE type = 'index' AND name IN \
             ('config_deployment_hold_branch', 'config_deployment_hold_head', \
             'config_check_suite_head') ORDER BY name",
            "SELECT CAST(\"notnull\" AS TEXT) FROM pragma_table_info('config_deployment') \
             WHERE name = 'number'",
        )
    } else {
        (
            "SELECT table_name::text FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_name LIKE 'config_%'",
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'config_deployment' \
             AND column_name LIKE 'push_%'",
            "SELECT indexname::text FROM pg_indexes WHERE schemaname = current_schema() \
             AND indexname IN ('config_deployment_hold_branch', 'config_deployment_hold_head', \
             'config_check_suite_head') ORDER BY indexname",
            "SELECT (is_nullable = 'NO')::int::text FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name = 'config_deployment' \
             AND column_name = 'number'",
        )
    };
    let tables: Vec<String> = select(&url, tables).into_iter().flatten().collect();
    assert!(tables.iter().any(|table| table == "config_deployment"));
    assert!(!tables.iter().any(|table| table == "config_waiting_deploy"));
    let mut columns: Vec<String> = select(&url, columns).into_iter().flatten().collect();
    columns.sort();
    assert_eq!(
        columns,
        [
            "push_branch",
            "push_head",
            "push_repository_id",
            "push_services"
        ]
    );
    // A Deployment waiting for CI has no number until it queues.
    let required: Vec<String> = select(&url, required).into_iter().flatten().collect();
    assert_eq!(required, ["0"]);
    let indexes: Vec<String> = select(&url, indexes).into_iter().flatten().collect();
    assert_eq!(
        indexes,
        [
            "config_check_suite_head",
            "config_deployment_hold_branch",
            "config_deployment_hold_head"
        ]
    );
}

fn publish(store: &ConfigStore, who: &Actor) {
    store
        .write_trusted(
            who,
            &ployz_store::Publish {
                id: None,
                environment: at("production"),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
            &ployz_store::Trusted {
                approval: ployz_store::Approval::NotRequired,
                ..ployz_store::Trusted::default()
            },
        )
        .unwrap();
}

/// The plain value an older Store kept in a copy's History after the copy sealed it and
/// added it again plain.
#[test]
fn a_plain_value_sealed_then_added_back_is_gone_from_history_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    {
        let store = ConfigStore::open(&url, backend::key()).unwrap();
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
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(uuid(3)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse("web").unwrap(),
                    image: Some("web:1".into()),
                    template: None,
                },
            )
            .unwrap();
        set(
            &store,
            &who,
            "production",
            &[("web.env.TOKEN", json!("plain-private"))],
        );
        backend::deploy(&store, &who, "production", 1);
        store
            .write(
                &who,
                &CreateEnvironment {
                    id: EnvironmentId::parse(uuid(9)).unwrap(),
                    project: None,
                    name: EnvironmentName::parse("fix-web").unwrap(),
                    region: None,
                    from: Some(EnvironmentName::parse("production").unwrap()),
                },
            )
            .unwrap();
        backend::deploy(&store, &who, "fix-web", 2);
        set(
            &store,
            &who,
            "production",
            &[(
                "web.env.TOKEN",
                backend::sealed_secret(&uuid(2), &uuid(3), "TOKEN", 1),
            )],
        );
        backend::deploy(&store, &who, "production", 3);
        let copy = store
            .read(
                &who,
                &ployz_store::ServiceQuery {
                    environment: at("fix-web"),
                    service: ServiceName::parse("web").unwrap(),
                },
            )
            .unwrap()
            .service
            .service
            .id;
        set(
            &store,
            &who,
            "fix-web",
            &[(
                "web.env.TOKEN",
                backend::sealed_secret(&uuid(9), copy.as_str(), "TOKEN", 2),
            )],
        );
        store
            .write(
                &who,
                &Edit {
                    environment: at("fix-web"),
                    expect: None,
                    changes: vec![Change::Unset {
                        path: SettingPath::parse("web.env.TOKEN").unwrap(),
                    }],
                },
            )
            .unwrap();
        set(
            &store,
            &who,
            "fix-web",
            &[("web.env.TOKEN", json!("plain-new"))],
        );
        run(
            &url,
            "CREATE TABLE kept_saved AS SELECT environment_id, revision, intent FROM config_saved;",
        );
        backend::deploy(&store, &who, "fix-web", 4);
        run(
            &url,
            "UPDATE config_saved SET intent = (SELECT intent FROM kept_saved \
               WHERE kept_saved.environment_id = config_saved.environment_id \
               AND kept_saved.revision = config_saved.revision) \
             WHERE EXISTS (SELECT 1 FROM kept_saved \
               WHERE kept_saved.environment_id = config_saved.environment_id \
               AND kept_saved.revision = config_saved.revision);
             DROP TABLE kept_saved;
             DELETE FROM config_migration WHERE name = '0031_scrub_sealed_history';",
        );
        assert!(
            backend::tables_holding(&url, "plain-private").contains(&"config_saved".to_owned())
        );
    }
    let _store = ConfigStore::open(&url, backend::key()).unwrap();
    assert!(!backend::tables_holding(&url, "plain-private").contains(&"config_saved".to_owned()));
    assert!(backend::tables_holding(&url, "plain-new").contains(&"config_saved".to_owned()));
}

/// Each Deployment a Store from before `0034_deployment_ended` took out of flight
/// without stamping its end gets one when the Store upgrades, and no other row
/// changes.
#[test]
fn every_deployment_that_left_flight_records_when_it_ended_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let id = |n: u8| format!("00000000-0000-4000-8000-0000000001{n:02}");
    // Deployment `n`'s status, ended, admitted, lease and started columns.
    let row = |n: u8| -> [String; 5] {
        select(
            &url,
            &format!(
                "SELECT status, CAST(ended AS TEXT), CAST(admitted AS TEXT), \
                 CAST(lease AS TEXT), CAST(started AS TEXT) FROM config_deployment \
                 WHERE id = '{}'",
                id(n)
            ),
        )
        .remove(0)
        .try_into()
        .unwrap()
    };
    let kept = {
        let (store, who) = shop_at(&url);
        // #1 superseded from the queue by #2, which applies.
        backend::admit(&store, &who, "production", 1);
        backend::deploy(&store, &who, "production", 2);
        // #3 abandoned after preparing.
        let three = backend::admit(&store, &who, "production", 3);
        let claimed = store.claim(&three, &runner).unwrap();
        backend::confirm(&store, &three, &claimed, &[], 0);
        store
            .record(&three, &runner, ployz_store::RunEvidence::Abandoned)
            .unwrap();
        // #4 prepared, taken over by #5, then records it was interrupted.
        let four = backend::admit(&store, &who, "production", 4);
        let claimed = store.claim(&four, &runner).unwrap();
        backend::confirm(&store, &four, &claimed, &[], 0);
        let five = backend::admit(&store, &who, "production", 5);
        store.claim(&five, &runner).unwrap();
        let interrupted: ployz_core::DeployOutcome<ployz_core::ExecutionError> =
            serde_json::from_value(json!({
                "type": "interrupted",
                // The one operation `backend::confirm` prepared, for web.
                "completed": [{"type": "remove_container", "machine_id": "a".repeat(32),
                               "container_id": format!("{:064x}", 0)}],
                "unexecuted": []
            }))
            .unwrap();
        store
            .record(
                &four,
                &runner,
                ployz_store::RunEvidence::Executed {
                    progress: Vec::new(),
                    outcome: Box::new(interrupted),
                    removed: Vec::new(),
                },
            )
            .unwrap();
        // #5 taken over live by #6, whose runner lease then lapses unwritten.
        let six = backend::admit(&store, &who, "production", 6);
        store.claim(&six, &runner).unwrap();
        // #7: a hold a newer push superseded.
        run(
            &url,
            &format!(
                "INSERT INTO config_deployment (id, organization_id, environment_id, status, \
                 saved_revision, services, nodes, namespace, run, credentials, admitted, \
                 ended, listed) \
                 SELECT '{}', organization_id, environment_id, 'superseded', saved_revision, \
                 services, '[]', namespace, run, credentials, admitted, admitted + 5, 100 \
                 FROM config_deployment WHERE id = '{}'",
                id(7),
                id(1)
            ),
        );
        // What a Store from before 0034 left.
        run(
            &url,
            &format!(
                "UPDATE config_deployment SET lease = lease - 3600 WHERE id = '{three}';
                 UPDATE config_deployment SET started = started - 3600, lease = started - 3000 \
                 WHERE id = '{six}';
                 UPDATE config_deployment SET ended = NULL \
                 WHERE id IN ('{}', '{three}', '{five}');
                 DELETE FROM config_migration WHERE name = '0034_deployment_ended';",
                id(1)
            ),
        );
        [2, 4, 6, 7].map(|n| (n, row(n)))
    };
    let [_, ended, ..] = row(5);
    assert_eq!(ended, "NULL");
    drop(ConfigStore::open(&url, backend::key()).unwrap());
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let int = |cell: &str| cell.parse::<i64>().unwrap();
    // Superseded from the queue: its admission.
    let [status, ended, admitted, ..] = row(1);
    assert_eq!((status.as_str(), ended), ("superseded", admitted));
    // Unknown, its runner lease past: that lease.
    let [status, ended, _, lease, _] = row(3);
    assert_eq!((status.as_str(), ended), ("unknown", lease));
    // Unknown, taken over while its runner lease held: when the Store upgraded.
    let [status, ended, _, lease, started] = row(5);
    assert_eq!(status, "unknown");
    let (ended, lease, started) = (int(&ended), int(&lease), int(&started));
    assert!(
        started <= ended && ended <= now && ended < lease,
        "{ended} {lease} {started}"
    );
    // Applied, interrupted after a takeover, lapsed but still `running`, and a
    // superseded hold: as they were.
    let [(_, applied), (_, interrupted), (_, lapsed), (_, hold)] = &kept;
    assert_eq!(
        [applied, interrupted, lapsed, hold]
            .map(|[status, ended, ..]| (status.as_str(), ended == "NULL")),
        [
            ("applied", false),
            ("unknown", false),
            ("running", true),
            ("superseded", false)
        ]
    );
    assert_eq!(kept.clone().map(|(n, _)| (n, row(n))), kept);
}

/// Each build its Servers held Building under a Deployment a Store from before
/// `0035_build_interrupted` took out of flight, and that shows an end, reads Failed
/// and interrupted when the Store upgrades, finished at that end. No other build
/// changes, opening the Store again changes nothing, and an older Store's writes and
/// reads still work on the table.
#[test]
fn every_build_its_deployment_ended_under_is_interrupted_after_upgrade() {
    const MESSAGE: &str =
        "The deployment ended or lost its runner before this build reported how it ended.";
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let id = |n: u8| format!("00000000-0000-4000-8000-0000000001{n:02}");
    let now = || {
        i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap()
    };
    let before = now();
    let (claimed, live) = (
        format!("runner = 'cloud-1', started = {}", before - 7200),
        before + 3600,
    );
    // Deployment `n`'s columns, and the build of web under it: status, message,
    // GitHub run and finished, as SQL.
    type Build = (&'static str, &'static str, &'static str, String);
    let cases: [(u8, String, Build); 12] = [
        (
            1,
            format!(
                "status = 'unknown', {claimed}, lease = {}, ended = NULL",
                before - 3600
            ),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            2,
            format!(
                "status = 'running', {claimed}, lease = {}, ended = NULL",
                before - 3600
            ),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            3,
            format!("status = 'failed', {claimed}, ended = {}", before - 100),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            4,
            format!("status = 'cancelled', {claimed}, ended = {}", before - 50),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            5,
            format!("status = 'failed', {claimed}, ended = {}", before - 100),
            ("building", "NULL", "NULL", (before - 500).to_string()),
        ),
        (
            6,
            format!("status = 'unknown', {claimed}, lease = {live}, ended = NULL"),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            7,
            format!("status = 'running', {claimed}, lease = {live}, ended = NULL"),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            8,
            format!("status = 'cancelling', {claimed}, lease = {live}, ended = NULL"),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
        (
            9,
            format!("status = 'cancelled', {claimed}, ended = {}", before - 50),
            ("building", "NULL", "'{\"run\": 9001}'", "NULL".into()),
        ),
        (
            10,
            format!("status = 'failed', {claimed}, ended = {}", before - 100),
            ("pending", "NULL", "NULL", "NULL".into()),
        ),
        (
            11,
            format!("status = 'failed', {claimed}, ended = {}", before - 100),
            (
                "failed",
                "'exit status 1'",
                "NULL",
                (before - 200).to_string(),
            ),
        ),
        (
            12,
            "status = 'failed', runner = NULL, started = NULL, lease = 0, ended = NULL".into(),
            ("building", "NULL", "NULL", "NULL".into()),
        ),
    ];
    {
        let (store, who) = shop_at(&url);
        for (n, ..) in &cases {
            backend::admit(&store, &who, "production", *n);
        }
    }
    // The schema before 0035, and the rows a Store from before it left.
    run(
        &url,
        "ALTER TABLE config_build DROP COLUMN interrupted;
         DELETE FROM config_migration WHERE name = '0035_build_interrupted';",
    );
    for (n, deployment, (status, message, github, finished)) in &cases {
        run(
            &url,
            &format!(
                "UPDATE config_deployment SET number = {n}, {deployment} WHERE id = '{id}';
                 INSERT INTO config_build (deployment_id, service, organization_id, commit_sha, \
                 status, message, log, github, started, finished) \
                 SELECT id, 'web', organization_id, NULL, '{status}', {message}, '', {github}, \
                 {}, {finished} FROM config_deployment WHERE id = '{id}';",
                before - 7000,
                id = id(*n),
            ),
        );
    }
    drop(ConfigStore::open(&url, backend::key()).unwrap());
    let after = now();
    let builds = || {
        select(
            &url,
            "SELECT deployment_id, service, status, CAST(interrupted AS TEXT), message, \
             github, CAST(started AS TEXT), CAST(finished AS TEXT) FROM config_build \
             ORDER BY deployment_id, service",
        )
    };
    let seen: Vec<_> = builds()
        .into_iter()
        .map(|row| {
            let [_, _, status, interrupted, message, _, _, finished]: [String; 8] =
                row.try_into().unwrap();
            (status, interrupted, message, finished)
        })
        .collect();
    let settled = |finished: i64| {
        (
            "failed".to_string(),
            "1".to_string(),
            MESSAGE.to_string(),
            finished.to_string(),
        )
    };
    let kept = |status: &str, message: &str, finished: &str| {
        (
            status.to_string(),
            "0".to_string(),
            message.to_string(),
            finished.to_string(),
        )
    };
    let upgraded: i64 = seen
        .get(5)
        .and_then(|(.., finished)| finished.parse().ok())
        .unwrap_or(0);
    assert_eq!(
        seen,
        [
            // Unknown, its runner lease past: that lease.
            settled(before - 3600),
            // Still `running` past its runner lease: that lease.
            settled(before - 3600),
            // Failed and Cancelled: when they ended.
            settled(before - 100),
            settled(before - 50),
            // Finished already: when it did.
            settled(before - 500),
            // Unknown, taken over while its runner lease held: when the Store upgraded.
            settled(upgraded),
            // Live, held by GitHub, never started, failed on its own, and under a row
            // no Store writes that shows no end: as they were.
            kept("building", "NULL", "NULL"),
            kept("building", "NULL", "NULL"),
            kept("building", "NULL", "NULL"),
            kept("pending", "NULL", "NULL"),
            kept("failed", "exit status 1", &(before - 200).to_string()),
            kept("building", "NULL", "NULL"),
        ]
    );
    assert!(
        (before..=after).contains(&upgraded),
        "{before} {upgraded} {after}"
    );
    // A Store from before 0035 names the columns it writes and reads (`build.rs`
    // `pin`, `record` and `rows`), so it adds a build as before, which the new
    // column's default leaves unmarked, and still reads the table.
    run(
        &url,
        &format!(
            "INSERT INTO config_build \
             (deployment_id, service, organization_id, commit_sha, status, message, log) \
             SELECT id, 'api', organization_id, NULL, 'pending', NULL, '' \
             FROM config_deployment WHERE id = '{}' \
             ON CONFLICT (deployment_id, service) DO NOTHING",
            id(7)
        ),
    );
    let older = select(
        &url,
        &format!(
            "SELECT service, commit_sha, status, message, log, github, organization_id, \
             CAST(started AS TEXT), CAST(finished AS TEXT), server, github_skipped \
             FROM config_build WHERE deployment_id = '{}' ORDER BY service",
            id(7)
        ),
    );
    assert_eq!(
        older
            .iter()
            .filter_map(|row| row.get(2).map(String::as_str))
            .collect::<Vec<_>>(),
        ["pending", "building"]
    );
    let all = builds();
    assert_eq!(
        all.iter()
            .filter(|row| row.get(1).is_some_and(|service| service == "api"))
            .filter_map(|row| row.get(3).map(String::as_str))
            .collect::<Vec<_>>(),
        ["0"]
    );
    // Opening the Store again runs nothing more.
    drop(ConfigStore::open(&url, backend::key()).unwrap());
    assert_eq!(builds(), all);
}

/// The schema as it was before `0063_sync_gone`, with a pair's base, an arrival, a
/// proposal, a receipt and a Never sync mark stored, one of them holding plain text.
const BEFORE_SYNC_GONE: &str = "
    CREATE TABLE config_sync_base (environment_id TEXT, other_id TEXT, organization_id TEXT, base TEXT);
    CREATE TABLE config_sync_arrival (environment_id TEXT, other_id TEXT, lineage TEXT, at TEXT, value TEXT);
    CREATE TABLE config_proposal (environment_id TEXT, id TEXT, source_environment_id TEXT);
    CREATE TABLE config_sync_receipt (sync_id TEXT, organization_id TEXT, receipt TEXT);
    CREATE TABLE config_never_sync (environment_id TEXT, lineage TEXT, at TEXT);
    DELETE FROM config_migration WHERE name = '0063_sync_gone';
";

#[test]
fn what_sync_remembered_goes_and_every_environment_still_reads() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_at(&url);
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(9)).unwrap(),
                project: None,
                name: EnvironmentName::parse("fix-web").unwrap(),
                region: None,
                from: Some(EnvironmentName::parse("production").unwrap()),
            },
        )
        .unwrap();
    drop(store);
    run(&url, BEFORE_SYNC_GONE);
    run(
        &url,
        &format!(
            "INSERT INTO config_sync_base VALUES ('{a}', '{b}', 'org', 'plain-private');
             INSERT INTO config_sync_arrival VALUES ('{a}', '{b}', '{c}', 'env.TOKEN', 'plain-private');
             INSERT INTO config_proposal VALUES ('{a}', '{c}', '{b}');
             INSERT INTO config_sync_receipt VALUES ('{c}', 'org', '{{}}');
             INSERT INTO config_never_sync VALUES ('{a}', '{c}', 'env.TOKEN');",
            a = uuid(2),
            b = uuid(9),
            c = uuid(3),
        ),
    );
    assert_eq!(
        backend::tables_holding(&url, "plain-private"),
        ["config_sync_arrival", "config_sync_base"]
    );
    let store = ConfigStore::open(&url, backend::key()).unwrap();
    assert!(backend::tables_holding(&url, "plain-private").is_empty());
    let compared = store
        .read(
            &who,
            &SyncQuery {
                from: at("fix-web"),
                into: at("production"),
            },
        )
        .unwrap();
    assert!(compared.rows.is_empty(), "{:?}", compared.rows);
}

/// What 0064 found: Branches, with no copied-from label and no preview start-from.
const BEFORE_STAND_ALONE: &str = "
    ALTER TABLE config_environment DROP COLUMN copied_from;
    ALTER TABLE config_pr_environment DROP COLUMN start_from_id;
    CREATE TABLE config_environment_branch (
        environment_id TEXT PRIMARY KEY REFERENCES config_environment (id) ON DELETE CASCADE,
        organization_id TEXT NOT NULL,
        parent_id TEXT NOT NULL REFERENCES config_environment (id) ON DELETE CASCADE,
        kept BIGINT NOT NULL,
        made_with TEXT NOT NULL
    );
    CREATE TABLE config_node_copied_from (environment_id TEXT, node_id TEXT, source_id TEXT,
        source_node_id TEXT, variable_id TEXT, key TEXT);
    DELETE FROM config_migration WHERE name = '0064_environments_stand_alone';
";

/// A Branch `fix-web` using production's `db` live (its private address, a plain
/// value and a sealed one) and a kept Branch `kept` upgrade to Environments that stand
/// alone: each remembers production as where it was copied from, the live references
/// become staged values, a sealed one Not set, and nothing deploys or is deleted.
#[test]
fn branches_stand_alone_after_upgrade_and_nothing_deploys_or_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_at(&url);
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(4)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("db").unwrap(),
                image: Some("postgres:17".into()),
                template: None,
            },
        )
        .unwrap();
    set(
        &store,
        &who,
        "production",
        &[
            ("db.env.USER", json!("app")),
            (
                "db.env.PASSWORD",
                backend::sealed_secret(&uuid(2), &uuid(4), "PASSWORD", 1),
            ),
            ("web.env.DB_HOST", json!("${{ db.PLOYZ_PRIVATE_DOMAIN }}")),
            ("web.env.DB_USER", json!("${{ db.USER }}")),
            ("web.env.DB_PASS", json!("${{ db.PASSWORD }}")),
        ],
    );
    backend::deploy(&store, &who, "production", 1);
    for (n, name) in [(9, "fix-web"), (10, "kept")] {
        store
            .write(
                &who,
                &CreateEnvironment {
                    id: EnvironmentId::parse(uuid(n)).unwrap(),
                    project: None,
                    name: EnvironmentName::parse(name).unwrap(),
                    region: None,
                    from: Some(EnvironmentName::parse("production").unwrap()),
                },
            )
            .unwrap();
    }
    // fix-web runs only its own web: db is production's, used live.
    store
        .write(
            &who,
            &ployz_store::RemoveService {
                environment: at("fix-web"),
                service: ServiceName::parse("db").unwrap(),
            },
        )
        .unwrap();
    backend::deploy(&store, &who, "fix-web", 2);
    drop(store);
    run(&url, BEFORE_STAND_ALONE);
    run(
        &url,
        &format!(
            "INSERT INTO config_environment_branch VALUES ('{fix}', 'org', '{production}', 0, '{{}}');
             INSERT INTO config_environment_branch VALUES ('{kept}', 'org', '{production}', 1, '{{}}');",
            fix = uuid(9),
            kept = uuid(10),
            production = uuid(2),
        ),
    );
    let deployments = backend::count(&url, "SELECT COUNT(*) FROM config_deployment");
    let applied = backend::count(&url, "SELECT COUNT(*) FROM config_applied");
    let revision = |url: &str| {
        backend::count(
            url,
            &format!(
                "SELECT working_revision FROM config_environment WHERE id = '{}'",
                uuid(9)
            ),
        )
    };
    let before = revision(&url);
    let sealed = backend::tables_holding(&url, &backend::ciphertext(1));

    let store = ConfigStore::open(&url, backend::key()).unwrap();
    let listed: Vec<(String, Option<String>)> = store
        .read(&who, &ployz_store::EnvironmentsQuery::default())
        .unwrap()
        .environments
        .into_iter()
        .map(|listing| {
            (
                listing.name.to_string(),
                listing.copied_from.map(|from| from.to_string()),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("fix-web".into(), Some("production".into())),
            ("kept".into(), Some("production".into())),
            ("production".into(), None),
        ]
    );
    assert_eq!(revision(&url), before + 1);
    let web = store
        .read(
            &who,
            &ployz_store::ServiceQuery {
                environment: at("fix-web"),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    let env = serde_json::to_value(&web).unwrap().to_string();
    assert!(env.contains("app"), "{env}");
    let review = store
        .read(
            &who,
            &ployz_store::DiffQuery {
                environment: at("fix-web"),
            },
        )
        .unwrap();
    let after = |path: &str| {
        review
            .changes
            .iter()
            .flat_map(|change| &change.settings)
            .find(|setting| setting.path == path)
            .unwrap_or_else(|| panic!("{path} isn't staged: {:?}", review.changes))
            .after
            .clone()
    };
    let host = after("web.env.DB_HOST");
    assert!(
        host.as_str()
            .is_some_and(|host| host.starts_with("db.") && host.ends_with(".internal")),
        "{host}"
    );
    assert_eq!(after("web.env.DB_USER"), json!("app"));
    assert_eq!(after("web.env.DB_PASS"), json!({ "secret": false }));
    assert!(review.broken.is_empty(), "{:?}", review.broken);
    // Nothing deployed, and nothing a Server holds was touched.
    assert_eq!(
        backend::count(&url, "SELECT COUNT(*) FROM config_deployment"),
        deployments
    );
    assert_eq!(
        backend::count(&url, "SELECT COUNT(*) FROM config_applied"),
        applied
    );
    // No sealed value's bytes landed anywhere new.
    assert_eq!(
        backend::tables_holding(&url, &backend::ciphertext(1)),
        sealed
    );
}

#[test]
fn an_environments_rule_is_its_first_rule_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) =
        ployz_store::testing::shop::shop_on(ConfigStore::open(&url, backend::key()).unwrap());
    ployz_store::testing::shop::registry_worker(&store, &who);
    let rules = |store: &ConfigStore| -> Vec<(String, u64)> {
        let view: ployz_store::RuleView = store
            .read(
                &who,
                &ployz_store::RuleQuery {
                    environment: EnvironmentRef::default(),
                    staged: false,
                },
            )
            .unwrap();
        (view.rules.iter())
            .map(|rule| {
                let rule = rule.open().unwrap();
                (rule.rule.to_string(), rule.generation)
            })
            .collect()
    };
    let before = rules(&store);
    assert_eq!(before.len(), 1, "{before:?}");
    drop(store);
    run(
        &url,
        "CREATE TABLE config_auto_deploy_rule (
             environment_id TEXT PRIMARY KEY,
             rule TEXT NOT NULL,
             generation BIGINT NOT NULL,
             ended BIGINT NOT NULL
         );
         INSERT INTO config_auto_deploy_rule
             SELECT environment_id, rule, generation, ended FROM config_auto_deploy_rules;
         DROP TABLE config_auto_deploy_rules;
         DELETE FROM config_migration WHERE name = '0067_auto_deploy_rules';",
    );
    let store = ConfigStore::open(&url, backend::key()).unwrap();
    assert_eq!(rules(&store), before);
}
