#![expect(
    clippy::indexing_slicing,
    reason = "Fixed JSON results use indexing; missing entries must fail the test."
)]

use ployz_core::{Keypair, RpcErrorCode, ServiceName};
use ployz_store::testing::backend;
use ployz_store::{
    Actor, Batch, Change, ConfigStore, CreateEnvironment, CreateProject, DatabaseTemplate, Edit,
    EnvironmentId, EnvironmentName, EnvironmentQuery, EnvironmentRef, NewDatabase, OrganizationId,
    ProjectId, ProjectName, SealingRecipient, ServiceLineageId, SettingPath, Trusted, VolumeId,
    VolumeName, VolumesQuery, data_volume_name,
};
use serde_json::{Map, Value, json};

fn who() -> Actor {
    Actor::system(OrganizationId::parse("org").unwrap())
}

fn new_database(name: &str, volume_name: &str) -> NewDatabase {
    NewDatabase {
        service: ServiceLineageId::parse("00000000-0000-4000-8000-000000000003").unwrap(),
        volume: VolumeId::parse("00000000-0000-4000-8000-000000000004").unwrap(),
        environment: EnvironmentRef::default(),
        name: ServiceName::parse(name).unwrap(),
        volume_name: VolumeName::parse(volume_name).unwrap(),
    }
}

#[test]
fn each_template_writes_the_batch_the_dashboard_does() {
    let batches: Map<String, Value> = DatabaseTemplate::ALL
        .into_iter()
        .map(|template| {
            let commands = template
                .preset()
                .commands(new_database("db-2", "db-2-data"))
                .unwrap();
            let batch = json!({ "command": "batch", "environment": EnvironmentRef::default(), "commands": commands });
            (template.to_string(), batch)
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&batches).unwrap();
    text.push('\n');
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/database_templates.json");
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

fn shop(store: &ConfigStore) {
    store
        .write(
            &who(),
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000002")
                    .unwrap(),
                region: None,
            },
        )
        .unwrap();
}

fn batch(template: DatabaseTemplate) -> Batch {
    Batch {
        environment: EnvironmentRef::default(),
        commands: template
            .preset()
            .commands(new_database("postgres", "postgres-data"))
            .unwrap(),
        expect: None,
    }
}

fn value(store: &ConfigStore, path: &str) -> Value {
    store
        .read(
            &who(),
            &EnvironmentQuery {
                path: Some(SettingPath::parse(path).unwrap()),
                ..EnvironmentQuery::default()
            },
        )
        .unwrap()
        .settings
        .remove(0)
        .value
}

#[test]
fn a_database_gets_its_volume_and_a_sealed_password_no_caller_sees() {
    let store = backend::open();
    shop(&store);
    let error = store
        .write(&who(), &batch(DatabaseTemplate::Postgres))
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert_eq!(error.message, "Add a server to set sealed values.");

    let trusted = Trusted {
        sealing: Some(SealingRecipient {
            public_key: Keypair::generate().public(),
        }),
        ..Trusted::default()
    };
    store
        .write_trusted(&who(), &batch(DatabaseTemplate::Postgres), &trusted)
        .unwrap();
    assert_eq!(
        value(&store, "postgres.env.POSTGRES_PASSWORD"),
        json!({ "secret": true })
    );
    assert_eq!(
        value(&store, "postgres.env.DATABASE_URL"),
        json!(
            "postgresql://${{ PGUSER }}:${{ POSTGRES_PASSWORD }}@${{ PLOYZ_PRIVATE_DOMAIN }}:5432/${{ PGDATABASE }}"
        )
    );
    assert_eq!(
        value(&store, "postgres.healthcheck")["command"],
        "pg_isready -h 127.0.0.1 -p 5432"
    );
    let volumes = store
        .read(
            &who(),
            &VolumesQuery {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap();
    let volume = json!(volumes.volumes);
    assert_eq!(volume[0]["name"], "postgres-data", "{volume:#}");

    store
        .write(
            &who(),
            &CreateEnvironment {
                id: EnvironmentId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: Some(EnvironmentName::parse("production").unwrap()),
            },
        )
        .unwrap();
    let refill = store
        .write_trusted(
            &who(),
            &Edit {
                environment: EnvironmentRef {
                    project: None,
                    environment: Some(EnvironmentName::parse("staging").unwrap()),
                },
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("postgres.env.POSTGRES_PASSWORD").unwrap(),
                    value: json!({ "secret": { "generate": true } }),
                }],
            },
            &trusted,
        )
        .unwrap_err();
    assert_eq!(
        refill.message,
        "postgres.POSTGRES_PASSWORD has no value yet. Deploy from the dashboard to make it."
    );
}

#[test]
fn a_data_volume_takes_the_first_free_name_that_fits_a_label() {
    let service = ServiceName::parse("postgres").unwrap();
    let name = |taken: &[&str]| data_volume_name(&service, taken.iter().copied());
    assert_eq!(name(&[]).as_str(), "postgres-data");
    assert_eq!(
        name(&["postgres-data", "postgres-data-2"]).as_str(),
        "postgres-data-3"
    );
    let long = ServiceName::parse("a".repeat(63)).unwrap();
    let fitted = data_volume_name(&long, std::iter::empty());
    assert_eq!(fitted.as_str().len(), 63);
    assert!(fitted.as_str().ends_with("a-data"));
}

#[test]
fn a_reserved_service_name_is_refused_not_a_crash() {
    let error = DatabaseTemplate::Postgres
        .preset()
        .commands(new_database("volumes", "volumes-data"))
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
}
