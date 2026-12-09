//! Planning a project file into its Environment: idempotent applies, removal of only
//! what the file applied, edits made since named, and stale plans refused.

use std::collections::BTreeMap;

use ployz_core::{Keypair, RpcErrorCode, ServiceName};
use ployz_store::testing::{backend, catalog};
use ployz_store::{
    Actor, BatchCommand, Change, ClusterDomain, ClusterDomainStatus, ConfigStore, CreateProject,
    CreateService, DomainEvidence, Edit, EnvironmentId, EnvironmentRef, Hostname, OrganizationId,
    ProjectChangeKind, ProjectId, ProjectName, ProjectNode, ProjectPlanQuery, ProjectPlanView,
    SealingRecipient, ServiceLineageId, SettingPath, TemplateEnvEntry, TemplateMount,
    TemplateService, TemplateSource, TemplateSpec, TemplateVolume, Trusted,
};
use serde_json::json;

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

fn shop() -> (ConfigStore, Actor, Trusted) {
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
    let trusted = Trusted {
        domains: DomainEvidence {
            cluster_domain: Some(ClusterDomain {
                name: Hostname::parse("org.ployz.app").unwrap(),
                status: ClusterDomainStatus::Ready,
            }),
            ..DomainEvidence::default()
        },
        sealing: Some(SealingRecipient {
            public_key: Keypair::generate().public(),
        }),
        ..Trusted::default()
    };
    (store, who, trusted)
}

fn spec(services: Vec<TemplateService>, volumes: Vec<TemplateVolume>) -> TemplateSpec {
    TemplateSpec {
        requires: Vec::new(),
        id: None,
        version: None,
        app_version: None,
        name: "shop".to_owned(),
        description: String::new(),
        category: String::new(),
        icon: String::new(),
        inputs: Vec::new(),
        services,
        volumes,
        configs: Vec::new(),
        groups: Vec::new(),
    }
}

fn service(key: &str, env: &[(&str, &str)]) -> TemplateService {
    TemplateService {
        key: key.to_owned(),
        source: TemplateSource::Image {
            image: "alpine:3.21".to_owned(),
        },
        template: None,
        start_command: None,
        replace_entrypoint: None,
        after: Vec::new(),
        pre_deploy_command: None,
        healthcheck: None,
        replicas: None,
        pre_deploy_timeout: None,
        stop_grace_period: None,
        stop_signal: None,
        restart_policy: None,
        build: None,
        public: None,
        domains: Vec::new(),
        cpu_limit: None,
        mem_limit: None,
        env: env
            .iter()
            .map(|(key, value)| {
                (
                    (*key).to_owned(),
                    TemplateEnvEntry {
                        value: (*value).to_owned(),
                        exported: false,
                        secret: false,
                    },
                )
            })
            .collect::<BTreeMap<_, _>>(),
    }
}

fn plan(store: &ConfigStore, who: &Actor, spec: &TemplateSpec) -> ProjectPlanView {
    store
        .read(
            who,
            &ProjectPlanQuery {
                environment: EnvironmentRef::default(),
                spec: Box::new(spec.clone()),
                source: "ployz.ts".to_owned(),
                secret_inputs_provided: Default::default(),
            },
        )
        .unwrap()
}

fn apply(
    store: &ConfigStore,
    who: &Actor,
    trusted: &Trusted,
    spec: &TemplateSpec,
) -> ProjectPlanView {
    let planned = plan(store, who, spec);
    store.write_trusted(who, &planned.batch, trusted).unwrap();
    planned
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
fn every_catalog_template_applied_as_a_project_file_plans_nothing_the_second_time() {
    for spec in catalog::specs() {
        let (store, who, trusted) = shop();
        let first = apply(&store, &who, &trusted, &spec);
        assert!(
            !first.is_empty(),
            "{} planned nothing on an empty Environment",
            spec.name
        );
        let again = plan(&store, &who, &spec);
        assert!(
            again.is_empty(),
            "{} plans changes after applying: {:#?}",
            spec.name,
            again.changes
        );
        assert!(
            matches!(
                again.batch.commands.as_slice(),
                [BatchCommand::RecordApplied(_)]
            ),
            "{} writes more than its record: {:#?}",
            spec.name,
            again.batch.commands
        );
    }
}

#[test]
fn removing_from_the_file_removes_only_what_the_file_applied() {
    let (store, who, trusted) = shop();
    let data = TemplateVolume {
        mounts: vec![TemplateMount {
            service: "worker".to_owned(),
            path: "/data".to_owned(),
        }],
        ..serde_json::from_value(json!({ "key": "data" })).unwrap()
    };
    apply(
        &store,
        &who,
        &trusted,
        &spec(
            vec![service("web", &[]), service("worker", &[])],
            vec![data],
        ),
    );
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(9)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("admin").unwrap(),
                image: Some("admin:1".to_owned()),
                template: None,
            },
        )
        .unwrap();

    let only_web = spec(vec![service("web", &[])], Vec::new());
    let planned = plan(&store, &who, &only_web);
    let removed = planned
        .changes
        .iter()
        .filter(|change| change.kind == ProjectChangeKind::Remove)
        .map(|change| (change.node, change.name.as_str(), change.destructive))
        .collect::<Vec<_>>();
    assert_eq!(
        removed,
        [
            (ProjectNode::Service, "worker", true),
            (ProjectNode::Volume, "data", true),
        ]
    );
    store.write_trusted(&who, &planned.batch, &trusted).unwrap();
    assert!(plan(&store, &who, &only_web).is_empty());
}

#[test]
fn a_change_made_since_the_last_apply_is_named_where_the_file_overwrites_it() {
    let (store, who, trusted) = shop();
    apply(
        &store,
        &who,
        &trusted,
        &spec(
            vec![service("web", &[("FOO", "1"), ("BAR", "1")])],
            Vec::new(),
        ),
    );
    set(&store, &who, "web.env.FOO", json!("2"));

    let planned = plan(
        &store,
        &who,
        &spec(
            vec![service("web", &[("FOO", "1"), ("BAR", "3")])],
            Vec::new(),
        ),
    );
    let [web] = planned.changes.as_slice() else {
        panic!("one change expected: {:#?}", planned.changes);
    };
    let fields = web
        .fields
        .iter()
        .map(|field| {
            (
                field.field.as_str(),
                field.from.clone(),
                field.to.clone(),
                field.changed_since_applied,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            ("env.BAR", Some(json!("1")), Some(json!("3")), false),
            ("env.FOO", Some(json!("2")), Some(json!("1")), true),
        ]
    );
}

#[test]
fn a_variable_the_file_drops_is_unset_and_a_generated_secret_is_kept() {
    let (store, who, trusted) = shop();
    let secret = r#"${{ secret(32, "a-zA-Z0-9") }}"#;
    apply(
        &store,
        &who,
        &trusted,
        &spec(
            vec![service("web", &[("KEY", secret), ("OLD", "x")])],
            Vec::new(),
        ),
    );
    let planned = plan(
        &store,
        &who,
        &spec(vec![service("web", &[("KEY", secret)])], Vec::new()),
    );
    let [web] = planned.changes.as_slice() else {
        panic!("one change expected: {:#?}", planned.changes);
    };
    assert_eq!(
        web.fields
            .iter()
            .map(|field| (field.field.as_str(), field.to.clone()))
            .collect::<Vec<_>>(),
        [("env.OLD", None)]
    );
    assert!(
        planned.secret_slots.is_empty(),
        "{:?}",
        planned.secret_slots
    );
}

#[test]
fn a_plan_is_refused_once_the_environment_moved_on() {
    let (store, who, trusted) = shop();
    let planned = plan(&store, &who, &spec(vec![service("web", &[])], Vec::new()));
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(9)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("admin").unwrap(),
                image: Some("admin:1".to_owned()),
                template: None,
            },
        )
        .unwrap();
    let refused = store
        .write_trusted(&who, &planned.batch, &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
}
