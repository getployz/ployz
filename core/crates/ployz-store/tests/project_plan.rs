use std::collections::BTreeMap;

use ployz_core::{ConfigFileName, ConfigName, Keypair, RpcErrorCode, ServiceName};
use ployz_store::testing::{backend, catalog};
use ployz_store::{
    Actor, AppliedQuery, BatchCommand, Change, ClusterDomain, ClusterDomainStatus, ConfigStore,
    CreateProject, CreateService, CreateVolume, DomainEvidence, Edit, EnvironmentId,
    EnvironmentQuery, EnvironmentRef, Hostname, OrganizationId, ProjectChangeKind, ProjectId,
    ProjectName, ProjectNode, ProjectPlanQuery, ProjectPlanView, PutConfigFile, RenameVolume,
    SealingRecipient, ServiceLineageId, SettingPath, TemplateConfig, TemplateEnvEntry,
    TemplateMount, TemplateService, TemplateSource, TemplateSpec, TemplateVolume, Trusted,
    VolumeName,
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
        variant: None,
        app_version: None,
        name: "shop".to_owned(),
        description: String::new(),
        kind: Default::default(),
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
                commit: Some("3f2a91c".to_owned()),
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
fn leaving_something_out_of_the_file_removes_it_wherever_it_was_made() {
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
            (ProjectNode::Service, "admin", true),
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
fn a_variable_the_file_leaves_out_is_unset_and_a_generated_secret_is_kept() {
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
    set(&store, &who, "web.env.MADE_HERE", json!("y"));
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
        [("env.MADE_HERE", None), ("env.OLD", None)]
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

fn removed(planned: &ProjectPlanView) -> Vec<(ProjectNode, &str)> {
    planned
        .changes
        .iter()
        .filter(|change| change.kind == ProjectChangeKind::Remove)
        .map(|change| (change.node, change.name.as_str()))
        .collect()
}

#[test]
fn what_the_dashboard_adds_beside_the_file_goes_on_the_next_apply() {
    let (store, who, trusted) = shop();
    let data: TemplateVolume = serde_json::from_value(json!({ "key": "data" })).unwrap();
    let files: TemplateConfig = serde_json::from_value(json!({
        "key": "app",
        "files": [{ "name": "app.toml", "content": "a = 1" }],
    }))
    .unwrap();
    let mut applied = spec(vec![service("web", &[])], vec![data]);
    applied.configs = vec![files];
    apply(&store, &who, &trusted, &applied);
    store
        .write(
            &who,
            &RenameVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                name: VolumeName::parse("data-old").unwrap(),
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &serde_json::from_value::<CreateVolume>(json!({
                "id": uuid(20),
                "name": "data",
            }))
            .unwrap(),
        )
        .unwrap();
    store
        .write(
            &who,
            &PutConfigFile {
                environment: EnvironmentRef::default(),
                config: ConfigName::parse("app").unwrap(),
                file: ConfigFileName::parse("extra.toml").unwrap(),
                content: "b = 2".to_owned(),
                mode: None,
                uid: None,
                gid: None,
            },
        )
        .unwrap();

    let planned = plan(&store, &who, &applied);
    assert_eq!(
        removed(&planned),
        [(ProjectNode::Volume, "data-old")],
        "{:#?}",
        planned.changes
    );
    assert!(
        planned
            .batch
            .commands
            .iter()
            .any(|command| matches!(command, BatchCommand::RemoveConfigFile(remove) if remove.file.as_str() == "extra.toml")),
        "{:#?}",
        planned.batch.commands
    );
    store.write_trusted(&who, &planned.batch, &trusted).unwrap();
    assert!(plan(&store, &who, &applied).is_empty());
}

#[test]
fn a_second_apply_of_a_plan_made_before_the_first_is_refused() {
    let (store, who, trusted) = shop();
    let web = spec(vec![service("web", &[])], Vec::new());
    apply(&store, &who, &trusted, &web);
    let first = plan(&store, &who, &web);
    let second = plan(&store, &who, &web);
    store.write_trusted(&who, &first.batch, &trusted).unwrap();
    let refused = store
        .write_trusted(&who, &second.batch, &trusted)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
}

#[test]
fn what_the_file_stops_declaring_goes_and_the_rest_converges() {
    let (store, who, trusted) = shop();
    let mut web = service("web", &[("PLAIN", "x"), ("SHARED", "y")]);
    web.healthcheck = Some(serde_json::from_value(json!({ "path": "/health" })).unwrap());
    web.env.get_mut("SHARED").unwrap().exported = true;
    apply(
        &store,
        &who,
        &trusted,
        &spec(vec![web, service("worker", &[])], Vec::new()),
    );

    let next = spec(
        vec![service(
            "web",
            &[
                ("PLAIN", r#"${{ secret(32, "a-zA-Z0-9") }}"#),
                ("shared", "y"),
            ],
        )],
        Vec::new(),
    );
    let planned = apply(&store, &who, &trusted, &next);
    assert_eq!(removed(&planned), [(ProjectNode::Service, "worker")]);
    let again = plan(&store, &who, &next);
    assert!(again.is_empty(), "{:#?}", again.changes);

    let view = store
        .read(
            &who,
            &EnvironmentQuery {
                environment: EnvironmentRef::default(),
                path: Some(SettingPath::parse("web").unwrap()),
                all: false,
            },
        )
        .unwrap();
    let values = serde_json::to_value(&view.values).unwrap();
    assert_eq!(values.pointer("/healthcheck"), None, "{values}");
    assert_eq!(
        values.pointer("/env/PLAIN"),
        Some(&json!({ "secret": true })),
        "{values}"
    );
    assert_eq!(values.pointer("/env/SHARED"), Some(&json!("y")), "{values}");

    let empty = spec(Vec::new(), Vec::new());
    let planned = apply(&store, &who, &trusted, &empty);
    assert_eq!(removed(&planned), [(ProjectNode::Service, "web")]);
}

#[test]
fn the_applied_view_names_the_last_apply() {
    let (store, who, trusted) = shop();
    let file = spec(
        vec![service("web", &[("FOO", "1")]), service("worker", &[])],
        Vec::new(),
    );
    apply(&store, &who, &trusted, &file);
    set(&store, &who, "web.env.FOO", json!("2"));

    let view = store.read(&who, &AppliedQuery::default()).unwrap();
    let applied = view.applied.expect("an applied record");
    assert_eq!(applied.commit.as_deref(), Some("3f2a91c"));
}

#[test]
fn a_setting_the_file_leaves_out_goes_back_to_its_default() {
    let (store, who, trusted) = shop();
    let file = spec(vec![service("web", &[])], Vec::new());
    apply(&store, &who, &trusted, &file);
    set(&store, &who, "web.replicas", json!(3));
    let planned = plan(&store, &who, &file);
    let [web] = planned.changes.as_slice() else {
        panic!("one change expected: {:#?}", planned.changes);
    };
    assert_eq!(
        web.fields
            .iter()
            .map(|field| (
                field.field.as_str(),
                field.to.clone(),
                field.changed_since_applied
            ))
            .collect::<Vec<_>>(),
        [("replicas", None, true)]
    );
    store.write_trusted(&who, &planned.batch, &trusted).unwrap();
    assert!(plan(&store, &who, &file).is_empty());
}
