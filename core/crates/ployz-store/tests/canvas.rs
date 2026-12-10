//! Unified `CanvasQuery` snapshot parity against the seven individual Environment views and
//! compact `service_defaults` expansion across every Service source kind.

use std::collections::BTreeMap;

use ployz_core::config::{ServiceGitAccess, VolumeKind};
use ployz_core::{ConfigFileName, ConfigName, ServiceName};
use ployz_store::testing::backend;
use ployz_store::{
    Actor, AuthorizedRepository, BranchName, CanvasQuery, Change, ConfigId, ConfigsQuery,
    CreateConfig, CreateEnvironment, CreateGitService, CreateProject, CreateService, CreateVolume,
    DiffQuery, Edit, EnvironmentId, EnvironmentName, EnvironmentQuery, EnvironmentRef,
    NamespaceQuery, OrganizationId, ProjectId, ProjectName, Publish, PutConfigFile, RenameService,
    RepositoryId, RepositoryName, RuleQuery, ServiceLineageId, ServicesQuery, SettingDefault,
    SettingPath, SettingRow, SourceKind, Trusted, VolumeId, VolumeName, VolumesQuery,
};
use serde_json::json;

fn uuid(n: u16) -> String {
    format!("00000000-0000-4000-8000-00000000{n:04x}")
}

fn expand_service_rows(
    settings: &[SettingRow],
    defaults: &[SettingDefault],
    service_name: &str,
    source: SourceKind,
) -> BTreeMap<String, SettingRow> {
    let prefix = format!("{service_name}.");
    let mut rows: BTreeMap<String, SettingRow> = settings
        .iter()
        .filter_map(|row| {
            let path = row.path.to_string();
            let suffix = path.strip_prefix(&prefix)?;
            Some((suffix.to_owned(), row.clone()))
        })
        .collect();
    for entry in defaults {
        if rows.contains_key(&entry.setting) {
            continue;
        }
        if let Some(sources) = &entry.sources
            && !sources.contains(&source)
        {
            continue;
        }
        let default = if entry.default_is_service_name {
            json!(service_name)
        } else {
            entry
                .source_defaults
                .get(&source)
                .cloned()
                .unwrap_or_else(|| entry.default.clone())
        };
        let path = SettingPath::parse(&format!("{service_name}.{}", entry.setting)).unwrap();
        rows.insert(
            entry.setting.clone(),
            SettingRow {
                path,
                value: default.clone(),
                default,
                apply: entry.apply,
                row: None,
                note: None,
            },
        );
    }
    rows
}

#[test]
fn canvas_matches_all_seven_split_views_and_expands_service_defaults_identically() {
    let store = backend::open();
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    let env = EnvironmentRef::default();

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

    // Image service, empty service, image_from service, private git service, public git service.
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(10)).unwrap(),
                environment: env.clone(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("nginx:1.27".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(11)).unwrap(),
                environment: env.clone(),
                name: ServiceName::parse("empty-svc").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();

    let trusted = Trusted {
        repositories: vec![
            AuthorizedRepository {
                repository: RepositoryName::parse("acme/private-api").unwrap(),
                repository_id: RepositoryId::parse(101).unwrap(),
                access: ServiceGitAccess::GithubInstallation { installation_id: 7 },
                default_branch: BranchName::parse("main").unwrap(),
                branches: vec![],
            },
            AuthorizedRepository {
                repository: RepositoryName::parse("acme/public-docs").unwrap(),
                repository_id: RepositoryId::parse(102).unwrap(),
                access: ServiceGitAccess::Public,
                default_branch: BranchName::parse("main").unwrap(),
                branches: vec![],
            },
        ],
        ..Trusted::default()
    };

    store
        .write_trusted(
            &who,
            &CreateGitService {
                id: ServiceLineageId::parse(uuid(12)).unwrap(),
                environment: env.clone(),
                name: ServiceName::parse("api").unwrap(),
                repository: RepositoryName::parse("acme/private-api").unwrap(),
                branch: None,
            },
            &trusted,
        )
        .unwrap();
    store
        .write_trusted(
            &who,
            &CreateGitService {
                id: ServiceLineageId::parse(uuid(13)).unwrap(),
                environment: env.clone(),
                name: ServiceName::parse("docs").unwrap(),
                repository: RepositoryName::parse("acme/public-docs").unwrap(),
                branch: None,
            },
            &trusted,
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(14)).unwrap(),
                environment: env.clone(),
                name: ServiceName::parse("worker").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &Edit {
                environment: env.clone(),
                expect: None,
                changes: vec![
                    Change::Set {
                        path: SettingPath::parse("worker.imageFrom").unwrap(),
                        value: json!("api"),
                    },
                    Change::Set {
                        path: SettingPath::parse("web.replicas").unwrap(),
                        value: json!(3),
                    },
                    Change::Set {
                        path: SettingPath::parse("web.env.PORT").unwrap(),
                        value: json!("8080"),
                    },
                    Change::Set {
                        path: SettingPath::parse("web.env.EMPTY_VAR").unwrap(),
                        value: json!(""),
                    },
                    Change::Set {
                        path: SettingPath::parse("web.env.PORT.exported").unwrap(),
                        value: json!(true),
                    },
                    Change::Set {
                        path: SettingPath::parse("web.env.SECRET_TOKEN").unwrap(),
                        value: json!({ "secret": backend::client_sealed(&uuid(2), &uuid(10), "SECRET_TOKEN", 1) }),
                    },
                ],
            },
        )
        .unwrap();

    // Rename `web` -> `frontend` so `privateDns` ("web") differs from its Service name ("frontend").
    store
        .write(
            &who,
            &RenameService {
                environment: env.clone(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("frontend").unwrap(),
            },
        )
        .unwrap();

    // Create volume & config, attach to `frontend`.
    store
        .write(
            &who,
            &CreateVolume {
                id: VolumeId::parse(uuid(20)).unwrap(),
                environment: env.clone(),
                name: VolumeName::parse("data").unwrap(),
                storage: VolumeKind::Docker {},
                mounts: vec![],
                shared_writes: true,
                storage_locked: false,
                restored_from: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &Edit {
                environment: env.clone(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("frontend.mounts.data").unwrap(),
                    value: json!("/data"),
                }],
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateConfig {
                id: ConfigId::parse(uuid(30)).unwrap(),
                environment: env.clone(),
                name: ConfigName::parse("nginx-conf").unwrap(),
                mounts: vec![],
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &PutConfigFile {
                environment: env.clone(),
                config: ConfigName::parse("nginx-conf").unwrap(),
                file: ConfigFileName::parse("site.conf").unwrap(),
                content: "server {}".into(),
                mode: None,
                uid: None,
                gid: None,
            },
        )
        .unwrap();

    // Publish once, then stage one more edit so `saved` and `diff` are both populated.
    store.write(&who, &Publish::default()).unwrap();
    store
        .write(
            &who,
            &Edit {
                environment: env.clone(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("api.cpuLimit").unwrap(),
                    value: json!(2),
                }],
            },
        )
        .unwrap();

    let canvas = store
        .read_trusted(
            &who,
            &CanvasQuery {
                environment: env.clone(),
            },
            &trusted,
        )
        .unwrap();
    let full_env = store
        .read(
            &who,
            &EnvironmentQuery {
                environment: env.clone(),
                path: None,
                all: true,
            },
        )
        .unwrap();
    let services = store
        .read(
            &who,
            &ServicesQuery {
                environment: env.clone(),
            },
        )
        .unwrap();
    let diff = store
        .read_trusted(
            &who,
            &DiffQuery {
                environment: env.clone(),
            },
            &trusted,
        )
        .unwrap();
    let volumes = store
        .read(
            &who,
            &VolumesQuery {
                environment: env.clone(),
            },
        )
        .unwrap();
    let configs = store
        .read(
            &who,
            &ConfigsQuery {
                environment: env.clone(),
            },
        )
        .unwrap();
    let namespace = store
        .read(
            &who,
            &NamespaceQuery {
                environment: env.clone(),
            },
        )
        .unwrap();
    let mut rule = store
        .read_trusted(
            &who,
            &RuleQuery {
                environment: env,
                staged: false,
            },
            &trusted,
        )
        .unwrap();

    assert_eq!(canvas.environment, diff.environment);
    assert_eq!(canvas.saved, diff.saved);
    assert_eq!(canvas.services, services);
    assert_eq!(canvas.diff, diff);
    assert_eq!(canvas.volumes, volumes);
    assert_eq!(canvas.configs, configs);
    assert_eq!(canvas.namespace, namespace);

    // Canvas rule omits lowered target/volumes while matching every rule status field.
    assert!(canvas.rule.target.is_empty());
    assert!(canvas.rule.volumes.is_empty());
    rule.target.clear();
    rule.volumes.clear();
    assert_eq!(canvas.rule, rule);

    // Compact settings must be strictly smaller than `all: true`.
    assert!(canvas.settings.settings.len() < full_env.settings.len());
    assert!(canvas.settings.hidden_defaults > 0);
    assert_eq!(canvas.settings.region, full_env.region);

    // Public Git service's `note` on `autoDeploy` and `waitForCi` must survive compaction even at default values.
    let docs_auto = canvas
        .settings
        .settings
        .iter()
        .find(|row| row.path.to_string() == "docs.autoDeploy")
        .expect("public git service autoDeploy row with note is kept");
    assert!(docs_auto.note.is_some());

    // Expanding compact settings with `service_defaults` reproduces every row of `all: true`
    // (except unexported `env.*.exported = false` rows which default to false).
    for svc in &canvas.services.services {
        let name = svc.service.name.as_str();
        let prefix = format!("{name}.");
        let expected: BTreeMap<String, SettingRow> = full_env
            .settings
            .iter()
            .filter_map(|row| {
                let path = row.path.to_string();
                let suffix = path.strip_prefix(&prefix)?;
                if suffix.starts_with("env.")
                    && suffix.ends_with(".exported")
                    && row.value == json!(false)
                {
                    return None;
                }
                Some((suffix.to_owned(), row.clone()))
            })
            .collect();
        let expanded = expand_service_rows(
            &canvas.settings.settings,
            &canvas.service_defaults,
            name,
            svc.source,
        );
        assert_eq!(
            expanded, expected,
            "expanded rows for service {name} ({:?}) must match all=true",
            svc.source
        );
    }

    // Copying the environment turns SECRET_TOKEN into a not_set secret (`{"secret": false}`):
    // verify compact Canvas settings retains it.
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(40)).unwrap(),
                project: Some(ProjectName::parse("shop").unwrap()),
                name: EnvironmentName::parse("staging").unwrap(),
                from: Some(EnvironmentName::parse("production").unwrap()),
                region: None,
            },
        )
        .unwrap();
    let staging = store
        .read(
            &who,
            &CanvasQuery {
                environment: EnvironmentRef {
                    project: Some(ProjectName::parse("shop").unwrap()),
                    environment: Some(EnvironmentName::parse("staging").unwrap()),
                },
            },
        )
        .unwrap();
    let not_set = staging
        .settings
        .settings
        .iter()
        .find(|row| row.path.to_string() == "frontend.env.SECRET_TOKEN")
        .expect("not_set secret row must be retained in compact canvas settings");
    assert_eq!(not_set.value, json!({ "secret": false }));
}
