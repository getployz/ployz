//! Current behavior on stored rows inherited through a 0.4 upgrade.

use ployz_core::ServiceName;
use ployz_store::{
    Actor, Change, ConfigStore, CreateProject, CreateService, Edit, EnvironmentId, EnvironmentName,
    EnvironmentRef, OrganizationId, ProjectId, ProjectName, ServiceLineageId, SettingPath,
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
