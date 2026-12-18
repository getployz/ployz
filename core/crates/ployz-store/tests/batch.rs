#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! A Batch: creates and edits in one transaction, all or none, through the Store's
//! interface only, on SQLite and on Postgres (see `backend`).

use ployz_core::config::VolumeKind;
use ployz_core::{RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, AddDomain, Batch, BatchCommand, Batched, Change, ClusterDomain, ClusterDomainStatus,
    ConfigStore, CreateProject, CreateService, CreateVolume, DomainEvidence, DomainName,
    DomainsQuery, Edit, EnvironmentId, EnvironmentQuery, EnvironmentRef, Hostname, Mount,
    OrganizationId, ProjectId, ProjectName, ServiceLineageId, ServicesQuery, SettingPath, Trusted,
    VolumeId, VolumeName, VolumesQuery, Written,
};
use serde_json::{Value, json};

use ployz_store::testing::backend;

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

fn shop() -> (ConfigStore, Actor) {
    let store = backend::open();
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
    (store, who)
}

/// Service `db`, Volume `db-data` mounted into it, and `env` patched onto it.
fn database(env: Value) -> Batch {
    Batch {
        environment: EnvironmentRef::default(),
        commands: vec![
            BatchCommand::CreateService(CreateService {
                id: ServiceLineageId::parse(uuid(3)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("db").unwrap(),
                image: Some("postgres:18".into()),
                template: None,
            }),
            BatchCommand::CreateVolume(CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                id: VolumeId::parse(uuid(4)).unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("db-data").unwrap(),
                storage: VolumeKind::Docker {},
                mounts: vec![Mount {
                    service: ServiceName::parse("db").unwrap(),
                    path: "/var/lib/postgresql/data".into(),
                }],
            }),
            BatchCommand::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Patch {
                    path: SettingPath::parse("db").unwrap(),
                    value: json!({ "env": env }),
                }],
            }),
        ],
        expect: None,
    }
}

fn services(store: &ConfigStore, who: &Actor) -> Vec<String> {
    let listed = store.read(who, &ServicesQuery::default()).unwrap();
    listed
        .services
        .into_iter()
        .map(|listing| listing.service.name.to_string())
        .collect()
}

fn volumes(store: &ConfigStore, who: &Actor) -> usize {
    store
        .read(who, &VolumesQuery::default())
        .unwrap()
        .volumes
        .len()
}

#[test]
fn a_batch_creates_a_mounted_configured_service_at_once() {
    let (store, who) = shop();
    let batch = database(json!({ "PGDATA": "/var/lib/postgresql/data/pgdata" }));
    let written = store.write(&who, &batch).unwrap().results;
    let wire = serde_json::to_value(Written::Batch(Batched {
        results: written.clone(),
    }))
    .unwrap();
    assert_eq!(wire["written"], "batch");
    assert!(matches!(
        written.as_slice(),
        [Written::Service(_), Written::Volume(_), Written::Edited(_)]
    ));

    let values = store
        .read(
            &who,
            &EnvironmentQuery {
                environment: EnvironmentRef::default(),
                path: Some(SettingPath::parse("db").unwrap()),
                all: false,
            },
        )
        .unwrap()
        .values
        .unwrap();
    assert_eq!(
        values["mounts"],
        json!({ "db-data": "/var/lib/postgresql/data" })
    );
    assert_eq!(
        values["env"]["PGDATA"],
        json!("/var/lib/postgresql/data/pgdata")
    );

    // A retry replays the creates instead of refusing them as duplicates, and its
    // edit changes nothing.
    let retried = store.write(&who, &batch).unwrap().results;
    assert_eq!(retried[..2], written[..2]);
    assert_eq!(services(&store, &who), ["db"]);
}

#[test]
fn a_failing_command_leaves_nothing_of_the_batch() {
    let (store, who) = shop();
    let error = store
        .write(&who, &database(json!({ "PGDATA": { "not": "a value" } })))
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert!(services(&store, &who).is_empty());
    assert_eq!(volumes(&store, &who), 0);
}

#[test]
fn a_batch_writes_one_environment_and_refuses_a_command_naming_another() {
    let (store, who) = shop();
    let mut batch = database(json!({}));
    if let BatchCommand::Edit(edit) = &mut batch.commands[2] {
        edit.environment.environment =
            Some(ployz_store::EnvironmentName::parse("staging").unwrap());
    }
    let error = store.write(&who, &batch).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert!(services(&store, &who).is_empty());
}

#[test]
fn a_batch_is_refused_whole_unless_working_state_is_where_it_expects() {
    let (store, who) = shop();
    let mut batch = database(json!({}));
    batch.expect = Some(ployz_store::Revision(9));
    let error = store.write(&who, &batch).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert!(services(&store, &who).is_empty());
}

#[test]
fn a_batch_adds_a_generated_domain_after_creating_a_service_and_replays_idempotently() {
    let (store, who) = shop();
    let trusted = Trusted {
        domains: DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: Hostname::parse("acme.ployz.test").unwrap(),
                status: ClusterDomainStatus::Ready,
            }),
            ..DomainEvidence::default()
        },
        ..Trusted::default()
    };
    let batch = Batch {
        environment: EnvironmentRef::default(),
        commands: vec![
            BatchCommand::CreateService(CreateService {
                id: ServiceLineageId::parse(uuid(10)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("nginx:1.27".into()),
                template: None,
            }),
            BatchCommand::AddDomain(AddDomain {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                hostname: None,
                prefix: None,
                port: Some(Some(5678)),
                login: None,
                only_add: false,
            }),
            BatchCommand::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Patch {
                    path: SettingPath::parse("web").unwrap(),
                    value: json!({ "env": { "APP_ENV": "production" } }),
                }],
            }),
        ],
        expect: None,
    };

    let written = store.write_trusted(&who, &batch, &trusted).unwrap().results;
    let [
        Written::Service(_),
        Written::DomainAdded(added),
        Written::Edited(_),
    ] = written.as_slice()
    else {
        panic!("unexpected batch results: {written:?}");
    };
    assert!(added.added);
    assert_eq!(added.written.domain.port, Some(5678));
    assert_eq!(
        added.written.domain.name,
        DomainName::Generated {
            prefix: "web".into(),
            hostname: Some("web.acme.ployz.test".into()),
        }
    );

    let domains = store
        .read_trusted(&who, &DomainsQuery::default(), &trusted)
        .unwrap()
        .domains;
    assert_eq!(domains.len(), 1);
    assert_eq!(domains[0].domain.name, added.written.domain.name);

    // Retrying the same batch replays CreateService and keeps the existing generated domain.
    let retried = store.write_trusted(&who, &batch, &trusted).unwrap().results;
    let [
        Written::Service(_),
        Written::DomainAdded(retried_domain),
        Written::Edited(_),
    ] = retried.as_slice()
    else {
        panic!("unexpected retried batch results: {retried:?}");
    };
    assert!(!retried_domain.added);
    assert_eq!(retried_domain.written.domain, added.written.domain);
    assert_eq!(
        store
            .read_trusted(&who, &DomainsQuery::default(), &trusted)
            .unwrap()
            .domains
            .len(),
        1
    );
}

#[test]
fn a_batch_refuses_a_custom_domain_and_rolls_back_earlier_commands() {
    let (store, who) = shop();
    let batch = Batch {
        environment: EnvironmentRef::default(),
        commands: vec![
            BatchCommand::CreateService(CreateService {
                id: ServiceLineageId::parse(uuid(11)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("nginx:1.27".into()),
                template: None,
            }),
            BatchCommand::AddDomain(AddDomain {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                hostname: Some(Hostname::parse("app.example.com").unwrap()),
                prefix: None,
                port: None,
                login: None,
                only_add: false,
            }),
        ],
        expect: None,
    };
    let error = store.write(&who, &batch).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(services(&store, &who).is_empty());
}

#[test]
fn a_batch_with_a_client_sealed_generated_secret_replays_idempotently() {
    let (store, who) = shop();
    let make_batch = |n: u8| {
        let mut sealed = backend::client_sealed(&uuid(2), &uuid(3), "POSTGRES_PASSWORD", n);
        sealed["generated"] = json!(r#"${{ secret(32, "a-zA-Z") }}"#);
        database(json!({ "POSTGRES_PASSWORD": { "secret": sealed } }))
    };

    let first = store.write(&who, &make_batch(1)).unwrap().results;
    let [
        Written::Service(_),
        Written::Volume(_),
        Written::Edited(edited),
    ] = first.as_slice()
    else {
        panic!("unexpected batch results: {first:?}");
    };
    assert_eq!(
        edited
            .staged
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["db.env.POSTGRES_PASSWORD"]
    );

    // Retrying the batch with a freshly sealed generated value replays CreateService
    // and keeps the original sealed secret untouched.
    let retried = store.write(&who, &make_batch(2)).unwrap().results;
    let [
        Written::Service(_),
        Written::Volume(_),
        Written::Edited(retried_edit),
    ] = retried.as_slice()
    else {
        panic!("unexpected retried batch results: {retried:?}");
    };
    assert!(retried_edit.staged.is_empty(), "{retried_edit:?}");
}
