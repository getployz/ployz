#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! The Config Store's behaviour suite, through its public interface only. It runs on
//! SQLite, and on Postgres when `PLOYZ_STORE_TEST_POSTGRES` names a server as
//! `postgres://USER:PASSWORD@HOST:PORT` (each test gets its own new database).

use ployz_core::{Region, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, Change, Command, ConfigStore, CreateEnvironment, CreateProject, CreateService,
    DiffQuery, Edit, EnvironmentId, EnvironmentName, EnvironmentQuery, EnvironmentRef,
    EnvironmentView, OrganizationId, ProjectId, ProjectName, Query, Revision, ServiceLineageId,
    SettingPath, Trusted, View, Written,
};
use serde_json::{Value, json};

use backend::{fresh_url, open};
use ployz_store::testing::backend;

fn actor(organization: &str) -> Actor {
    Actor::system(OrganizationId::parse(organization).unwrap())
}

/// A fixed UUID per label, so replays reuse IDs.
fn uuid(label: &str) -> String {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, label.as_bytes()).to_string()
}

fn create_project(name: &str) -> CreateProject {
    CreateProject {
        id: ProjectId::parse(uuid(&format!("project-{name}"))).unwrap(),
        name: ProjectName::parse(name).unwrap(),
        default_environment: EnvironmentId::parse(uuid(&format!("env-{name}"))).unwrap(),
        region: None,
    }
}

fn create_environment(id: &str, project: Option<&str>, name: &str) -> CreateEnvironment {
    CreateEnvironment {
        id: EnvironmentId::parse(uuid(id)).unwrap(),
        project: project.map(|project| ProjectName::parse(project).unwrap()),
        name: EnvironmentName::parse(name).unwrap(),
        region: None,
        from: None,
    }
}

fn create_service(id: &str, name: &str, image: &str) -> CreateService {
    CreateService {
        id: ServiceLineageId::parse(uuid(id)).unwrap(),
        environment: EnvironmentRef::default(),
        name: ServiceName::parse(name).unwrap(),
        image: Some(image.into()),
        template: None,
    }
}

fn path(path: &str) -> SettingPath {
    SettingPath::parse(path).unwrap()
}

fn set(at: &str, value: Value) -> Change {
    Change::Set {
        path: path(at),
        value,
    }
}

fn edit(expect: Option<u64>, changes: Vec<Change>) -> Edit {
    Edit {
        environment: EnvironmentRef::default(),
        expect: expect.map(Revision),
        changes,
    }
}

fn get(store: &ConfigStore, who: &Actor, at: Option<&str>) -> EnvironmentView {
    let query = EnvironmentQuery {
        environment: EnvironmentRef::default(),
        path: at.map(path),
        all: false,
    };
    store.read(who, &query).unwrap()
}

fn value(store: &ConfigStore, who: &Actor, path: &str) -> Value {
    get(store, who, Some(path)).settings.remove(0).value
}

fn paths(paths: &[SettingPath]) -> Vec<String> {
    paths.iter().map(ToString::to_string).collect()
}

/// A store with Project `shop` and Service `web` running nginx.
fn shop() -> (ConfigStore, Actor) {
    let store = open();
    let who = actor("org");
    store.write(&who, &create_project("shop")).unwrap();
    store
        .write(&who, &create_service("svc-web", "web", "nginx:1"))
        .unwrap();
    (store, who)
}

#[test]
fn a_new_project_opens_an_empty_default_environment() {
    let store = open();
    let who = actor("org");
    let created = store.write(&who, &create_project("shop")).unwrap();
    assert_eq!(created.environment.name.as_str(), "production");
    let view = get(&store, &who, None);
    assert_eq!(view.environment, created.environment);
    assert!(view.settings.is_empty());
}

#[test]
fn an_image_service_shows_every_setting_with_its_default() {
    let store = open();
    let who = actor("org");
    store.write(&who, &create_project("shop")).unwrap();
    let created = store
        .write(&who, &create_service("svc-web", "web", "nginx:1"))
        .unwrap();
    assert_eq!(
        paths(&created.staged),
        [
            "web.after",
            "web.cpuLimit",
            "web.healthcheck",
            "web.image",
            "web.maxRetries",
            "web.memLimit",
            "web.placement",
            "web.preDeployCommand",
            "web.preDeployTimeout",
            "web.privateDns",
            "web.replaceEntrypoint",
            "web.replicas",
            "web.restartPolicy",
            "web.snapshotBeforeStart",
            "web.startCommand",
            "web.stopGracePeriod",
            "web.stopSignal",
            "web.update",
            "web.updateOrder",
        ]
    );
    let view = get(&store, &who, Some("web"));
    assert_eq!(view.environment.revision, Revision(2));
    assert_eq!(
        serde_json::to_value(&view.settings).unwrap(),
        json!([
            { "path": "web.after", "value": null, "default": null, "apply": "staged" },
            { "path": "web.cpuLimit", "value": null, "default": null, "apply": "staged" },
            { "path": "web.healthcheck", "value": null, "default": null, "apply": "staged" },
            { "path": "web.image", "value": "nginx:1", "default": null, "apply": "staged" },
            { "path": "web.maxRetries", "value": 10, "default": 10, "apply": "staged" },
            { "path": "web.memLimit", "value": null, "default": null, "apply": "staged" },
            { "path": "web.placement", "value": null, "default": null, "apply": "staged" },
            { "path": "web.preDeployCommand", "value": null, "default": null, "apply": "staged" },
            { "path": "web.preDeployTimeout", "value": 300, "default": 300, "apply": "staged" },
            { "path": "web.privateDns", "value": "web", "default": "web", "apply": "staged" },
            { "path": "web.registryCredential", "value": null, "default": null, "apply": "immediate" },
            { "path": "web.replaceEntrypoint", "value": null, "default": null, "apply": "staged" },
            { "path": "web.replicas", "value": 1, "default": 1, "apply": "staged" },
            { "path": "web.restartPolicy", "value": "unless-stopped", "default": "unless-stopped", "apply": "staged" },
            { "path": "web.snapshotBeforeStart", "value": null, "default": null, "apply": "staged" },
            { "path": "web.startCommand", "value": null, "default": null, "apply": "staged" },
            { "path": "web.stopGracePeriod", "value": 30, "default": 30, "apply": "staged" },
            { "path": "web.stopSignal", "value": null, "default": null, "apply": "staged" },
            { "path": "web.template", "value": null, "default": null, "apply": "immediate" },
            { "path": "web.update", "value": null, "default": null, "apply": "staged" },
            { "path": "web.updateOrder", "value": null, "default": null, "apply": "staged" },
            { "path": "web.autoDeploy", "value": false, "default": false, "apply": "immediate" },
        ])
    );
    assert_eq!(
        json!(view.values),
        json!({ "autoDeploy": false, "image": "nginx:1", "maxRetries": 10, "privateDns": "web", "replicas": 1, "restartPolicy": "unless-stopped", "stopGracePeriod": 30, "preDeployTimeout": 300 })
    );
}

#[test]
fn the_whole_environment_shows_only_what_is_set_unless_all() {
    let (store, who) = shop();
    store
        .write(&who, &edit(None, vec![set("web.cpuLimit", json!("0.5"))]))
        .unwrap();
    let view = get(&store, &who, None);
    let rows = view
        .settings
        .iter()
        .map(|row| row.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(paths(&rows), ["web.cpuLimit", "web.image"]);
    assert_eq!(view.values, None);
    let query = EnvironmentQuery {
        all: true,
        ..EnvironmentQuery::default()
    };
    let all = store.read(&who, &query).unwrap();
    assert_eq!(all.settings.len(), 22);
    assert_eq!(get(&store, &who, Some("web.cpuLimit")).settings.len(), 1);
}

fn patch(value: Value) -> Change {
    Change::Patch {
        path: path("web"),
        value,
    }
}

#[test]
fn every_setting_round_trips_get_patch_get() {
    let (store, who) = shop();
    let catalog = ployz_store::catalog::schema(Some("web")).unwrap();
    let view = get(&store, &who, Some("web"));
    let mut values = view.values.unwrap();
    let applies = |name: &str| {
        view.settings
            .iter()
            .any(|row| row.path.to_string() == format!("web.{name}"))
    };
    for (name, setting) in catalog["properties"].as_object().unwrap() {
        if !applies(name) {
            continue; // Source and build Settings of a Git-backed Service: see tests/git.rs.
        }
        if name == "registryCredential" {
            continue; // Needs a stored credential first: see tests/registry.rs.
        }
        if name == "update" {
            continue; // A version of what the Service runs: see tests/image_pin.rs.
        }
        values.insert(name.clone(), setting["examples"][0].clone());
    }
    store
        .write(
            &who,
            &edit(None, vec![patch(Value::Object(values.clone()))]),
        )
        .unwrap();
    let after = get(&store, &who, Some("web")).values.unwrap();
    // A size reads back as GB.
    assert_eq!(values["memLimit"], "1GiB");
    values.insert("memLimit".to_owned(), json!(1.073_741_824));
    assert_eq!(json!(after), json!(values));
    let again = store
        .write(&who, &edit(None, vec![patch(Value::Object(after))]))
        .unwrap();
    assert!(again.staged.is_empty(), "sending get back changes nothing");
}

#[test]
fn a_memory_limit_takes_a_size_with_a_unit_and_refuses_bytes() {
    let (store, who) = shop();
    for (given, gb) in [
        (json!("1GiB"), json!(1.073_741_824)),
        (json!("512 MiB"), json!(0.536_870_912)),
        (json!("2"), json!(2.0)),
        (json!(0.5), json!(0.5)),
    ] {
        store
            .write(&who, &edit(None, vec![set("web.memLimit", given.clone())]))
            .unwrap();
        assert_eq!(value(&store, &who, "web.memLimit"), gb, "{given}");
    }
    store
        .write(
            &who,
            &edit(None, vec![patch(json!({ "memLimit": "1GiB" }))]),
        )
        .unwrap();
    assert_eq!(value(&store, &who, "web.memLimit"), json!(1.073_741_824));

    let bytes = store
        .write(
            &who,
            &edit(None, vec![set("web.memLimit", json!(1_073_741_824))]),
        )
        .unwrap_err();
    assert_eq!(bytes.code, RpcErrorCode::InvalidArgument);
    assert_eq!(
        bytes.message,
        "memLimit: 1073741824 is above the most, 1024 GB. It looks like bytes: 1 GiB is \"1GiB\"."
    );
    assert_eq!(bytes.details["example"], "1GiB");
    for refused in [
        json!("1gib"),
        json!("1 KiB"),
        json!("2TiB"),
        json!(2000),
        json!(0),
        json!(0.001),
        json!("5MiB"),
    ] {
        let error = store
            .write(
                &who,
                &edit(None, vec![set("web.memLimit", refused.clone())]),
            )
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{refused}");
        assert!(!error.message.contains("looks like bytes"), "{refused}");
    }
    assert_eq!(value(&store, &who, "web.memLimit"), json!(1.073_741_824));
    let floor = store
        .write(&who, &edit(None, vec![set("web.memLimit", json!(0.001))]))
        .unwrap_err();
    assert_eq!(
        floor.message,
        "memLimit: expected at least 0.01 GB (10 MB): Docker refuses less than 6 MiB"
    );
    store
        .write(&who, &edit(None, vec![set("web.memLimit", json!("10MB"))]))
        .unwrap();
    assert_eq!(value(&store, &who, "web.memLimit"), json!(0.01));
}

#[test]
fn settings_refuse_a_region_no_server_is_in_and_stage_nothing() {
    let store = open();
    let who = actor(&uuid("org-region"));
    store.write(&who, &create_project("shop")).unwrap();
    let seen = Trusted {
        regions: Some(
            ["fsn", "syd"]
                .map(|region| Region::parse(region).unwrap())
                .into(),
        ),
        ..Trusted::default()
    };
    let region = |name: &str| edit(None, vec![set("@environment.region", json!(name))]);
    let staged = || {
        let query = DiffQuery {
            environment: EnvironmentRef::default(),
        };
        store.read(&who, &query).unwrap().region
    };

    let refused = store
        .write_trusted(&who, &region("lhr"), &seen)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert_eq!(refused.details.get("regions"), Some(&json!(["fsn", "syd"])));
    assert_eq!(staged(), None);

    store.write_trusted(&who, &region("fsn"), &seen).unwrap();
    assert_eq!(staged().unwrap().after, Some(Region::parse("fsn").unwrap()));
}

#[test]
fn a_region_no_label_could_spell_is_refused_before_a_label_command_is_suggested() {
    let store = open();
    let who = actor(&uuid("org-region-grammar"));
    store.write(&who, &create_project("shop")).unwrap();
    let unlabelled = Trusted {
        regions: Some([].into()),
        ..Trusted::default()
    };

    let refused = store
        .write_trusted(
            &who,
            &edit(None, vec![set("@environment.region", json!("not valid"))]),
            &unlabelled,
        )
        .unwrap_err();

    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert!(
        !refused.details.to_string().contains("not valid"),
        "{}",
        refused.details
    );
}

#[test]
fn a_read_of_every_setting_keeps_the_region_out_of_the_paths_an_older_ployz_parses() {
    let (store, who) = shop();
    let region = edit(None, vec![set("@environment.region", json!("fsn"))]);
    store.write(&who, &region).unwrap();

    let every = get(&store, &who, None);
    assert_eq!(every.region, Some(Region::parse("fsn").unwrap()));
    let paths: Vec<String> = every
        .settings
        .iter()
        .map(|row| row.path.to_string())
        .collect();
    assert!(!paths.is_empty());
    assert!(paths.iter().all(|path| !path.starts_with('@')), "{paths:?}");

    let named = get(&store, &who, Some("@environment.region"));
    assert_eq!(
        named
            .settings
            .iter()
            .map(|row| &row.value)
            .collect::<Vec<_>>(),
        [&json!("fsn")]
    );
}

#[test]
fn replicas_by_region_refuse_a_region_no_server_is_in_and_stage_nothing() {
    let (store, who) = shop();
    let seen = Trusted {
        regions: Some(
            ["fsn", "syd"]
                .map(|region| Region::parse(region).unwrap())
                .into(),
        ),
        ..Trusted::default()
    };
    let typed = set("web.replicas", json!(r#"{"fsn":1,"lhr":1}"#));

    let refused = store
        .write_trusted(&who, &edit(None, vec![typed]), &seen)
        .unwrap_err();
    assert_eq!(refused.message, "No Server is in lhr. Regions: fsn, syd.");
    assert_eq!(value(&store, &who, "web.replicas"), json!(1));

    let counts = patch(json!({ "replicas": { "FSN": 2, "syd": 1 } }));
    store
        .write_trusted(&who, &edit(None, vec![counts]), &seen)
        .unwrap();
    assert_eq!(
        value(&store, &who, "web.replicas"),
        json!({ "fsn": 2, "syd": 1 })
    );
}

#[test]
fn a_patch_keeps_omitted_settings_and_never_clears() {
    let (store, who) = shop();
    store
        .write(&who, &edit(None, vec![set("web.memLimit", json!(2))]))
        .unwrap();
    let edited = store
        .write(&who, &edit(None, vec![patch(json!({ "replicas": 3 }))]))
        .unwrap();
    assert_eq!(paths(&edited.staged), ["web.replicas"]);
    assert_eq!(value(&store, &who, "web.memLimit"), json!(2.0));
    for (body, code) in [
        (json!({ "memLimit": null }), RpcErrorCode::InvalidArgument),
        (json!({ "replica": 2 }), RpcErrorCode::InvalidArgument),
        (json!([1]), RpcErrorCode::InvalidArgument),
    ] {
        let error = store
            .write(&who, &edit(None, vec![patch(body.clone())]))
            .unwrap_err();
        assert_eq!(error.code, code, "{body}");
    }
    let error = store
        .write(
            &who,
            &edit(
                None,
                vec![Change::Patch {
                    path: path("web.replicas"),
                    value: json!({}),
                }],
            ),
        )
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert_eq!(value(&store, &who, "web.memLimit"), json!(2.0));
}

#[test]
fn set_stages_text_values_and_unset_restores_the_default() {
    let (store, who) = shop();
    let edited = store
        .write(
            &who,
            &edit(
                None,
                vec![
                    set("web.replicas", json!("3")),
                    set("web.startCommand", json!("  nginx -g 'daemon off;' ")),
                    set("web.image", json!("nginx:2")),
                ],
            ),
        )
        .unwrap();
    // The new image applies first, so the other changes land on it.
    assert_eq!(
        paths(&edited.staged),
        ["web.image", "web.replicas", "web.startCommand"]
    );
    assert!(edited.immediate.is_empty());
    assert_eq!(edited.environment.revision, Revision(3));
    assert_eq!(value(&store, &who, "web.replicas"), json!(3));
    assert_eq!(
        value(&store, &who, "web.startCommand"),
        json!("nginx -g 'daemon off;'")
    );
    assert_eq!(value(&store, &who, "web.image"), json!("nginx:2"));

    store
        .write(
            &who,
            &edit(
                None,
                vec![
                    Change::Unset {
                        path: path("web.replicas"),
                    },
                    Change::Unset {
                        path: path("web.startCommand"),
                    },
                ],
            ),
        )
        .unwrap();
    assert_eq!(value(&store, &who, "web.replicas"), json!(1));
    assert_eq!(value(&store, &who, "web.startCommand"), Value::Null);
}

#[test]
fn a_new_start_command_keeps_the_image_entrypoint_until_told_to_replace_it() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &edit(
                None,
                vec![set(
                    "web.startCommand",
                    json!("postgres -c shared_buffers=256MB"),
                )],
            ),
        )
        .unwrap();
    assert_eq!(value(&store, &who, "web.replaceEntrypoint"), Value::Null);

    store
        .write(
            &who,
            &edit(None, vec![set("web.replaceEntrypoint", json!(true))]),
        )
        .unwrap();
    assert_eq!(value(&store, &who, "web.replaceEntrypoint"), json!(true));

    store
        .write(
            &who,
            &edit(
                None,
                vec![Change::Unset {
                    path: path("web.replaceEntrypoint"),
                }],
            ),
        )
        .unwrap();
    assert_eq!(value(&store, &who, "web.replaceEntrypoint"), Value::Null);
}

#[test]
fn a_command_given_as_a_json_list_runs_as_arguments() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &edit(
                None,
                vec![set(
                    "web.preDeployCommand",
                    json!(r#"["snuba", "bootstrap", "--force"]"#),
                )],
            ),
        )
        .unwrap();
    assert_eq!(
        value(&store, &who, "web.preDeployCommand"),
        json!(["snuba", "bootstrap", "--force"])
    );
    let refused = store
        .write(
            &who,
            &edit(None, vec![set("web.preDeployCommand", json!(["", "x"]))]),
        )
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
}

#[test]
fn an_edit_that_changes_nothing_keeps_the_revision() {
    let (store, who) = shop();
    let edited = store
        .write(&who, &edit(None, vec![set("web.replicas", json!(1))]))
        .unwrap();
    assert_eq!(edited.environment.revision, Revision(2));
    assert!(edited.staged.is_empty());
}

#[test]
fn an_identical_replay_returns_the_first_result_and_a_different_body_conflicts() {
    let (store, who) = shop();
    let first = get(&store, &who, None);
    let replay = store
        .write(
            &who,
            &Command::CreateService(create_service("svc-web", "web", "nginx:1")),
        )
        .unwrap();
    let Written::Service(replayed) = replay else {
        panic!("expected a Service");
    };
    assert_eq!(replayed.environment.revision, Revision(2));
    assert_eq!(get(&store, &who, None), first, "a replay writes nothing");

    for different in [
        Command::CreateService(create_service("svc-web", "web", "nginx:2")),
        Command::CreateService(create_service("svc-web", "api", "nginx:1")),
        Command::CreateEnvironment(create_environment("svc-web", None, "staging")),
        // The Default Environment's ID is the create's too.
        Command::CreateEnvironment(create_environment("env-shop", None, "staging")),
        Command::CreateProject(CreateProject {
            default_environment: EnvironmentId::parse(uuid("svc-web")).unwrap(),
            ..create_project("blog")
        }),
    ] {
        let error = store.write(&who, &different).unwrap_err();
        assert_eq!(
            error.code,
            RpcErrorCode::Conflict,
            "{different:?}: {error:?}"
        );
    }
    let error = store
        .write(&actor("other"), &create_project("shop"))
        .unwrap_err();
    assert_eq!(
        error.code,
        RpcErrorCode::Conflict,
        "another Organization reuses the ID"
    );
}

#[test]
fn a_misspelled_field_is_refused_rather_than_ignored() {
    let command = |guard: &str| {
        json!({
            "command": "edit",
            guard: 2,
            "changes": [{ "op": "set", "path": "web.replicas", "value": 2 }],
        })
    };
    assert!(serde_json::from_value::<Command>(command("expect")).is_ok());
    assert!(serde_json::from_value::<Command>(command("expected")).is_err());
    let query = json!({ "query": "environment", "environment": { "env": "staging" } });
    assert!(serde_json::from_value::<Query>(query).is_err());
}

#[test]
fn an_expected_revision_refuses_when_working_state_moved() {
    let (store, who) = shop();
    store
        .write(&who, &edit(Some(2), vec![set("web.replicas", json!(2))]))
        .unwrap();
    let error = store
        .write(&who, &edit(Some(2), vec![set("web.replicas", json!(4))]))
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert_eq!(error.details, json!({ "revision": 3 }));
    assert_eq!(value(&store, &who, "web.replicas"), json!(2));
}

#[test]
fn concurrent_blind_edits_to_different_settings_all_survive() {
    let dir = tempfile::tempdir().unwrap();
    let url = fresh_url(&dir);
    let who = actor("org");
    let first = ConfigStore::open(&url, backend::key()).unwrap();
    first.write(&who, &create_project("shop")).unwrap();
    first
        .write(&who, &create_service("svc-web", "web", "nginx:1"))
        .unwrap();
    // Two handles on one file: two CLI processes editing the same Environment.
    let second = ConfigStore::open(&url, backend::key()).unwrap();
    std::thread::scope(|scope| {
        let replicas = scope.spawn(|| {
            for n in 2..12 {
                first
                    .write(&who, &edit(None, vec![set("web.replicas", json!(n))]))
                    .unwrap();
            }
        });
        let command = scope.spawn(|| {
            for n in 0..10 {
                second
                    .write(
                        &who,
                        &edit(
                            None,
                            vec![set("web.startCommand", json!(format!("run {n}")))],
                        ),
                    )
                    .unwrap();
            }
        });
        replicas.join().unwrap();
        command.join().unwrap();
    });
    assert_eq!(value(&first, &who, "web.replicas"), json!(11));
    assert_eq!(value(&first, &who, "web.startCommand"), json!("run 9"));
    assert_eq!(get(&second, &who, None).environment.revision, Revision(22));
}

#[test]
fn a_failed_edit_writes_none_of_its_changes() {
    let (store, who) = shop();
    let error = store
        .write(
            &who,
            &edit(
                None,
                vec![
                    set("web.replicas", json!(5)),
                    set("web.replicas", json!(99)),
                ],
            ),
        )
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert!(
        !error.message.contains("99"),
        "an invalid value is never echoed: {error:?}"
    );
    assert_eq!(value(&store, &who, "web.replicas"), json!(1));
}

#[test]
fn wrong_paths_and_values_name_the_fix() {
    // `volumes` names no Service: only `volumes.VOLUME` a Volume.
    assert_eq!(
        ployz_store::NodeName::parse("volumes").unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
    // Service names are lowercase, so a capitalised one can only mean that Service.
    assert_eq!(
        SettingPath::parse("WEB.replicas").unwrap(),
        SettingPath::parse("web.replicas").unwrap()
    );
    let error = SettingPath::parse("web.replica").unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert_eq!(error.details["did_you_mean"], "replicas");
    // The closest Setting's type and an example, so the fix needs no second read.
    assert_eq!(error.details["expected"]["anyOf"][0]["type"], "integer");
    assert_eq!(error.details["example"], 3);
    assert_eq!(
        error.details["valid_children"],
        json!([
            "after",
            "cpuLimit",
            "healthcheck",
            "image",
            "imageFrom",
            "maxRetries",
            "memLimit",
            "placement",
            "preDeployCommand",
            "preDeployTimeout",
            "privateDns",
            "registryCredential",
            "replaceEntrypoint",
            "replicas",
            "restartPolicy",
            "snapshotBeforeStart",
            "startCommand",
            "stopGracePeriod",
            "stopSignal",
            "template",
            "update",
            "updateOrder",
            "repository",
            "branch",
            "rootDir",
            "buildMethod",
            "dockerfilePath",
            "buildCommand",
            "autoDeploy",
            "waitForCi",
            "watchPaths",
            "preferredBuilder",
            "env",
            "mounts",
            "domains"
        ])
    );
    let error = SettingPath::parse("web.evn.DATABASE_URL").unwrap_err();
    assert_eq!(error.details["did_you_mean"], "env");
    let error = SettingPath::parse("Web!.replicas").unwrap_err();
    assert!(!error.message.contains("Web!"), "{error:?}");

    let (store, who) = shop();
    let cases = [
        (set("web.replicas", json!(0)), RpcErrorCode::InvalidArgument),
        (set("api.replicas", json!(2)), RpcErrorCode::NotFound),
        (set("web", json!(2)), RpcErrorCode::InvalidArgument),
        (
            set("web.replicas", Value::Null),
            RpcErrorCode::InvalidArgument,
        ),
        (
            set("web.replicas", json!("many")),
            RpcErrorCode::InvalidArgument,
        ),
        (set("web.image", json!(7)), RpcErrorCode::InvalidArgument),
        // The source is set by its image or repository; only Discard takes it whole.
        (
            set("web.source", json!({ "type": "image", "image": "nginx" })),
            RpcErrorCode::InvalidArgument,
        ),
        (
            set("web.privateDns", json!("Not a name")),
            RpcErrorCode::InvalidArgument,
        ),
    ];
    for (change, code) in cases {
        let error = store
            .write(&who, &edit(None, vec![change.clone()]))
            .unwrap_err();
        assert_eq!(error.code, code, "{change:?}: {error:?}");
    }
    let error = store
        .write(&who, &edit(None, vec![set("web.cpuLimit", json!(65))]))
        .unwrap_err();
    assert_eq!(
        error.details,
        json!({
            "setting": "cpuLimit",
            "expected": { "type": "number", "exclusiveMinimum": 0, "maximum": 64.0 },
            "example": 0.5,
        })
    );
    let error = store
        .write(&who, &edit(None, vec![set("api.replicas", json!(2))]))
        .unwrap_err();
    assert_eq!(error.details, json!({ "valid_children": ["web"] }));
    let error = store
        .write(&who, &edit(None, vec![set("wbe.replicas", json!(2))]))
        .unwrap_err();
    assert_eq!(error.details["did_you_mean"], "web");
}

#[test]
fn malformed_ids_and_names_are_refused_without_echo() {
    type Parse = fn(&str) -> Result<(), ployz_core::RpcError>;
    let cases: [(Parse, &str); 7] = [
        (|value| OrganizationId::parse(value).map(drop), "bad org!"),
        (|value| OrganizationId::parse(value).map(drop), ""),
        (|value| ProjectId::parse(value).map(drop), "not-a-uuid"),
        (|value| EnvironmentId::parse(value).map(drop), "staging"),
        (|value| ServiceLineageId::parse(value).map(drop), "web"),
        (|value| ProjectName::parse(value).map(drop), "Shop_1"),
        (|value| EnvironmentName::parse(value).map(drop), "-prod"),
    ];
    for (parse, value) in cases {
        let error = parse(value).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{value:?}");
        assert!(
            value.is_empty() || !error.message.contains(value),
            "{value:?} echoed: {error:?}"
        );
    }
}

#[test]
fn names_resolve_within_one_organization() {
    let (store, who) = shop();
    store.write(&who, &create_project("blog")).unwrap();
    let query = Query::Environment(EnvironmentQuery::default());
    let error = store.read(&who, &query).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Ambiguous);
    assert_eq!(error.details, json!({ "projects": ["blog", "shop"] }));

    let error = store.read(&actor("other"), &query).unwrap_err();
    assert_eq!(
        error.code,
        RpcErrorCode::NotFound,
        "another Organization sees nothing"
    );
    assert_eq!(
        error.details,
        json!({
            "next": "ployz project new NAME",
            "follow_up": { "kind": "project_new" },
        })
    );

    let mut duplicate = create_service("svc-api", "web", "nginx:1");
    duplicate.environment.project = Some(ProjectName::parse("shop").unwrap());
    let error = store.write(&who, &duplicate).unwrap_err();
    assert_eq!(
        error.code,
        RpcErrorCode::Conflict,
        "names are unique in an Environment"
    );
}

#[test]
fn environments_are_created_in_a_named_project_and_addressed_by_name() {
    let (store, who) = shop();
    store.write(&who, &create_project("blog")).unwrap();
    store
        .write(
            &who,
            &create_environment("env-staging", Some("shop"), "staging"),
        )
        .unwrap();
    let mut query = EnvironmentQuery {
        environment: EnvironmentRef {
            project: Some(ProjectName::parse("shop").unwrap()),
            environment: Some(EnvironmentName::parse("staging").unwrap()),
        },
        path: None,
        all: true,
    };
    let view = store.read(&who, &query).unwrap();
    assert!(view.settings.is_empty(), "web lives in production only");

    query.environment.environment = Some(EnvironmentName::parse("preview").unwrap());
    let error = store.read(&who, &query).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::NotFound);
    assert_eq!(
        error.details,
        json!({
            "next": "ployz env ls --project shop",
            "follow_up": { "kind": "environment_list", "project": "shop" },
            "valid_children": ["production", "staging"],
        })
    );
}

#[test]
fn project_and_environment_names_never_clash_across_projects() {
    let store = open();
    let who = actor("org");
    store.write(&who, &create_project("a-b")).unwrap();
    store.write(&who, &create_project("a")).unwrap();
    store
        .write(&who, &create_environment("env-c", Some("a-b"), "c"))
        .unwrap();
    store
        .write(&who, &create_environment("env-b-c", Some("a"), "b-c"))
        .unwrap();
}

#[test]
fn the_wire_and_typed_forms_agree() {
    let store = open();
    let who = actor("org");
    let Written::Project(created) = store
        .write(&who, &Command::CreateProject(create_project("shop")))
        .unwrap()
    else {
        panic!("expected a Project");
    };
    let View::Environment(view) = store
        .read(&who, &Query::Environment(EnvironmentQuery::default()))
        .unwrap()
    else {
        panic!("expected an Environment");
    };
    assert_eq!(view.environment, created.environment);
    assert_eq!(
        store.write(&who, &create_project("shop")).unwrap(),
        created,
        "a typed replay of a wire create"
    );
}

#[test]
fn only_postgres_and_sqlite_urls_open() {
    let error = ConfigStore::open("mysql://localhost/store", backend::key())
        .err()
        .unwrap();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
}

#[test]
fn a_healthcheck_sets_by_path_command_or_object_and_unsets_to_none() {
    let (store, who) = shop();
    let write = |change: Change| store.write(&who, &edit(None, vec![change]));
    write(set("web.healthcheck", json!("/up"))).unwrap();
    assert_eq!(
        value(&store, &who, "web.healthcheck"),
        json!({ "path": "/up", "timeoutSeconds": 300 })
    );
    // An object sets both; a path alone keeps the timeout.
    write(set(
        "web.healthcheck",
        json!({ "path": "/ready", "timeoutSeconds": "30" }),
    ))
    .unwrap();
    write(set("web.healthcheck", json!("/live"))).unwrap();
    assert_eq!(
        value(&store, &who, "web.healthcheck"),
        json!({ "path": "/live", "timeoutSeconds": 30 })
    );
    // `set web.healthcheck={...}` sends the object as text.
    write(set(
        "web.healthcheck",
        json!(r#"{"path":"/health","timeoutSeconds":30}"#),
    ))
    .unwrap();
    assert_eq!(
        value(&store, &who, "web.healthcheck"),
        json!({ "path": "/health", "timeoutSeconds": 30 })
    );
    write(set("web.healthcheck", json!({ "command": " pg_isready " }))).unwrap();
    assert_eq!(
        value(&store, &who, "web.healthcheck"),
        json!({ "command": "pg_isready", "timeoutSeconds": 30 })
    );
    write(set(
        "web.healthcheck",
        json!({ "command": "redis-cli ping", "timeoutSeconds": 45 }),
    ))
    .unwrap();
    write(set("web.healthcheck", json!("/up"))).unwrap();
    assert_eq!(
        value(&store, &who, "web.healthcheck"),
        json!({ "path": "/up", "timeoutSeconds": 45 })
    );
    write(set(
        "web.healthcheck",
        json!({ "path": "/up", "port": "9000", "timeoutSeconds": 3600 }),
    ))
    .unwrap();
    write(set("web.healthcheck", json!("/ready"))).unwrap();
    assert_eq!(
        value(&store, &who, "web.healthcheck"),
        json!({ "path": "/ready", "port": 9000, "timeoutSeconds": 3600 })
    );
    for bad in [
        json!({ "path": "/x", "port": 0 }),
        json!({ "path": "/x", "port": 65536 }),
        json!({ "command": "true", "port": 80 }),
        json!("up"),
        json!({ "path": "/x", "timeoutSeconds": 0 }),
        json!(3),
        json!({ "command": " " }),
        json!({ "command": "true", "timeoutSeconds": 3601 }),
        json!({ "command": "true", "path": "/up" }),
        json!({ "timeoutSeconds": 30 }),
    ] {
        let error = write(set("web.healthcheck", bad.clone())).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{bad}");
    }
    write(Change::Unset {
        path: path("web.healthcheck"),
    })
    .unwrap();
    assert_eq!(value(&store, &who, "web.healthcheck"), Value::Null);
}

#[test]
fn private_dns_is_staged_unique_and_unset_to_the_service_name() {
    let (store, who) = shop();
    store
        .write(&who, &create_service("svc-api", "api", "caddy:2"))
        .unwrap();
    let write = |change: Change| store.write(&who, &edit(None, vec![change]));
    let taken = write(set("web.privateDns", json!("api"))).unwrap_err();
    assert_eq!(taken.code, RpcErrorCode::Conflict);
    let staged = write(set("web.privateDns", json!("front"))).unwrap();
    assert_eq!(paths(&staged.staged), ["web.privateDns"]);
    // Another Service can't take that name either, as a name or its own Private DNS.
    let taken = write(set("api.privateDns", json!("front"))).unwrap_err();
    assert_eq!(taken.code, RpcErrorCode::Conflict);
    store
        .write(
            &who,
            &ployz_store::RenameService {
                environment: EnvironmentRef::default(),
                service: ployz_core::ServiceName::parse("web").unwrap(),
                name: ployz_core::ServiceName::parse("site").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(value(&store, &who, "site.privateDns"), json!("front"));
    write(Change::Unset {
        path: path("site.privateDns"),
    })
    .unwrap();
    assert_eq!(value(&store, &who, "site.privateDns"), json!("site"));
}

#[test]
fn a_postgres_restart_fails_no_command_after_it() {
    let Ok(server) = std::env::var("PLOYZ_STORE_TEST_POSTGRES") else {
        return;
    };
    let url = fresh_url(&tempfile::tempdir().unwrap());
    let store = ConfigStore::open(&url, backend::key()).unwrap();
    let who = actor(&uuid("org-restart"));
    store.write(&who, &create_project("shop")).unwrap();
    // A restart ends every connection, the ones the Store keeps idle included.
    let database = url.rsplit('/').next().unwrap();
    backend::execute(
        &server,
        &format!(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '{database}'"
        ),
    );
    // pg_terminate_backend only signals; wait until those sessions are gone, as after a restart.
    let mut admin = postgres::Client::connect(&server, postgres::NoTls).unwrap();
    while admin
        .query_one(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = $1",
            &[&database],
        )
        .unwrap()
        .get::<_, i64>(0)
        > 0
    {
        // real-wait: Postgres ends the terminated sessions on its own and signals no one.
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    store.write(&who, &create_project("blog")).unwrap();
}
