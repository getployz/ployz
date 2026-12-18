#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Sync through the Store's interface only, on SQLite and on Postgres (see
//! `backend`): a compare between any two Environments of a Project, brought in by
//! ticked row, each at the fingerprint it was read at, never deleting; a row that
//! moved since clashes alone, and a secret the receiver lacks arrives with the
//! value given or without one.

use std::collections::BTreeMap;

use ployz_core::{RpcError, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, Change, ConfigStore, CreateEnvironment, CreateProject, CreateService, Edit,
    EnvironmentId, EnvironmentName, EnvironmentRef, OrganizationId, ProjectId, ProjectName,
    RenameService, SealingTargetsQuery, SealingTargetsView, SecretValue, ServiceLineageId,
    ServiceQuery, SettingPath, SyncChange, SyncChanges, SyncQuery, SyncRow, SyncView, Synced,
    Trusted,
};
use serde_json::{Value, json};

use backend::deploy;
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

/// production runs `web` (image `web:1`, `PLAIN=1`) and `db`; Branch `fix-web` has
/// its own `web` and uses `db` live.
fn shop(deployed: bool) -> (ConfigStore, Actor) {
    shop_in(backend::open(), deployed)
}

fn shop_in(store: ConfigStore, deployed: bool) -> (ConfigStore, Actor) {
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
    for (n, name, image) in [(3, "web", "web:1"), (4, "db", "postgres:17")] {
        service(&store, &who, "production", n, name, image);
    }
    set(
        &store,
        &who,
        "production",
        &[
            ("web.env.PLAIN", json!("1")),
            ("web.env.DB_URL", json!("${{ db.PLOYZ_PRIVATE_DOMAIN }}")),
        ],
    );
    if deployed {
        deploy(&store, &who, "production", 1);
    }
    copy(&store, &who, 9, "production", "fix-web");
    (store, who)
}

/// A Copy `name` of `from`.
fn copy(store: &ConfigStore, who: &Actor, n: u8, from: &str, name: &str) {
    store
        .write(
            who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(n)).unwrap(),
                project: None,
                name: EnvironmentName::parse(name).unwrap(),
                region: None,
                from: Some(EnvironmentName::parse(from).unwrap()),
            },
        )
        .unwrap();
}

fn service(store: &ConfigStore, who: &Actor, environment: &str, n: u8, name: &str, image: &str) {
    store
        .write(
            who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(n)).unwrap(),
                environment: at(environment),
                name: ServiceName::parse(name).unwrap(),
                image: Some(image.into()),
                template: None,
            },
        )
        .unwrap();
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

fn values(store: &ConfigStore, who: &Actor, environment: &str, service: &str) -> Value {
    Value::Object(
        store
            .read(
                who,
                &ServiceQuery {
                    environment: at(environment),
                    service: ServiceName::parse(service).unwrap(),
                },
            )
            .unwrap()
            .values,
    )
}

fn services(store: &ConfigStore, who: &Actor, environment: &str) -> Vec<String> {
    store
        .read(
            who,
            &ployz_store::ServicesQuery {
                environment: at(environment),
            },
        )
        .unwrap()
        .services
        .into_iter()
        .map(|listing| listing.service.name.to_string())
        .collect()
}

/// What a Sync from `from` into `into` would bring in.
fn offered(store: &ConfigStore, who: &Actor, from: &str, into: &str) -> SyncView {
    store
        .read(
            who,
            &SyncQuery {
                from: at(from),
                into: at(into),
            },
        )
        .unwrap()
}

/// What a Sync from fix-web into production would bring in.
fn view(store: &ConfigStore, who: &Actor) -> SyncView {
    offered(store, who, "fix-web", "production")
}

/// The rows offered, by label, sorted.
fn labels(view: &SyncView) -> Vec<String> {
    let mut labels: Vec<String> = view.rows.iter().map(|row| row.at.to_string()).collect();
    labels.sort_unstable();
    labels
}

fn row<'view>(view: &'view SyncView, label: &str) -> &'view SyncRow {
    view.rows
        .iter()
        .find(|row| row.at.to_string() == label)
        .unwrap()
}

/// Sync what `view` offers: the rows named `picks`, or else every ticked one, each
/// at the fingerprint it was read at.
fn sync(view: &SyncView, picks: Option<&[&str]>) -> SyncChanges {
    SyncChanges {
        from: at(view.from.name.as_str()),
        into: at(view.into.name.as_str()),
        rows: match picks {
            None => view.ticked(),
            Some(picks) => picks.iter().map(|label| row(view, label).pick()).collect(),
        },
        values: BTreeMap::new(),
    }
}

/// Sync `from` into `into`, the rows named `picks` or else those ticked.
fn sync_into(
    store: &ConfigStore,
    who: &Actor,
    (from, into): (&str, &str),
    picks: Option<&[&str]>,
) -> Synced {
    let view = offered(store, who, from, into);
    store.write(who, &sync(&view, picks)).unwrap()
}

#[test]
fn a_row_lands_in_what_the_receiver_calls_its_node() {
    let (store, who) = shop(false);
    // production renames web to site; fix-web makes a site of its own:
    // `site.env.X` names web's X in production and the new site's in fix-web.
    store
        .write(
            &who,
            &RenameService {
                environment: at("production"),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("site").unwrap(),
            },
        )
        .unwrap();
    service(&store, &who, "fix-web", 5, "site", "site:1");
    set(
        &store,
        &who,
        "fix-web",
        &[("web.env.X", json!("web")), ("site.env.X", json!("site"))],
    );
    let review = view(&store, &who);
    // Picked by its row, only web's X lands, in what production calls site.
    store
        .write(&who, &sync(&review, Some(&["web.env.X"])))
        .unwrap();
    assert_eq!(
        values(&store, &who, "production", "site")["env"]["X"],
        json!("web")
    );
    assert_eq!(services(&store, &who, "production"), ["db", "site"]);
}

#[test]
fn a_synced_mount_never_lands_where_the_receiver_mounts_another_volume() {
    let (store, who) = shop(false);
    let volume = |environment: &str, n: u8, name: &str, at: &str| {
        store
            .write(
                &who,
                &ployz_store::CreateVolume {
                    shared_writes: false,
                    storage_locked: false,
                    restored_from: None,
                    storage: ployz_core::config::VolumeKind::Docker {},
                    id: ployz_store::VolumeId::parse(uuid(n)).unwrap(),
                    environment: self::at(environment),
                    name: ployz_store::VolumeName::parse(name).unwrap(),
                    mounts: vec![ployz_store::Mount {
                        service: ServiceName::parse("web").unwrap(),
                        path: at.into(),
                    }],
                },
            )
            .unwrap();
    };
    volume("production", 20, "logs", "/logs");
    copy(&store, &who, 21, "production", "fix-logs");
    set(
        &store,
        &who,
        "fix-logs",
        &[("web.mounts.logs", json!("/x"))],
    );
    volume("production", 22, "cache", "/x/");
    let review = offered(&store, &who, "fix-logs", "production");
    let refused = store
        .write(&who, &sync(&review, Some(&["web.mounts.logs"])))
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(
        refused.message,
        "web already mounts Volume cache at /x; pick another directory"
    );
}

#[test]
fn roots_sync_into_a_branch_they_didnt_make_and_into_each_other() {
    let (store, who) = shop(false);
    copy(&store, &who, 10, "fix-web", "fix-a");
    set(&store, &who, "fix-a", &[("web.image", json!("web:2"))]);
    set(&store, &who, "production", &[("web.env.ROOT", json!("1"))]);
    // Into a Branch of its Branch: every difference is offered, and the receiver
    // brings in only what it ticks.
    let skip = offered(&store, &who, "production", "fix-a");
    assert_eq!(labels(&skip), ["web.env.ROOT", "web.source"]);
    store
        .write(&who, &sync(&skip, Some(&["web.env.ROOT"])))
        .unwrap();
    let web = values(&store, &who, "fix-a", "web");
    assert_eq!(
        (&web["image"], &web["env"]["ROOT"]),
        (&json!("web:2"), &json!("1"))
    );

    // Two roots: staging gets all of production.
    store
        .write(
            &who,
            &ployz_store::CreateEnvironment {
                id: EnvironmentId::parse(uuid(20)).unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    let first = offered(&store, &who, "production", "staging");
    assert_eq!(
        labels(&first),
        [
            "db",
            "web",
            "web.env.DB_URL",
            "web.env.PLAIN",
            "web.env.ROOT"
        ]
    );
    sync_into(&store, &who, ("production", "staging"), None);
    assert_eq!(
        values(&store, &who, "staging", "web")["image"],
        json!("web:1")
    );
    assert!(
        offered(&store, &who, "production", "staging")
            .rows
            .is_empty()
    );
    // Then what differs either way; staging keeps its own image by not ticking it.
    set(&store, &who, "staging", &[("web.image", json!("web:s"))]);
    set(&store, &who, "production", &[("web.env.PLAIN", json!("2"))]);
    let next = offered(&store, &who, "production", "staging");
    assert_eq!(labels(&next), ["web.env.PLAIN", "web.source"]);
    store
        .write(&who, &sync(&next, Some(&["web.env.PLAIN"])))
        .unwrap();
    let web = values(&store, &who, "staging", "web");
    assert_eq!(
        (&web["image"], &web["env"]["PLAIN"]),
        (&json!("web:s"), &json!("2"))
    );
}

#[test]
fn a_sync_stays_within_its_project() {
    let (store, who) = shop(false);
    let review = view(&store, &who);
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse(uuid(30)).unwrap(),
                name: ProjectName::parse("blog").unwrap(),
                default_environment: EnvironmentId::parse(uuid(31)).unwrap(),
                region: None,
            },
        )
        .unwrap();
    let in_project = |project: &str, environment: &str| EnvironmentRef {
        project: Some(ProjectName::parse(project).unwrap()),
        environment: Some(EnvironmentName::parse(environment).unwrap()),
    };
    let across = SyncQuery {
        from: in_project("shop", "fix-web"),
        into: in_project("blog", "production"),
    };
    let refused = store.read(&who, &across).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert_eq!(
        refused.details["next"],
        json!("ployz env sync --from ENV --project blog --env production")
    );
    let refused = store
        .write(
            &who,
            &SyncChanges {
                from: across.from,
                into: across.into,
                ..sync(&review, None)
            },
        )
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);

    // Nor from itself.
    let itself = store
        .read(
            &who,
            &SyncQuery {
                from: in_project("shop", "production"),
                into: in_project("shop", "production"),
            },
        )
        .unwrap_err();
    assert_eq!(itself.message, "production can't sync from itself");
}

#[test]
fn a_copy_and_a_sync_still_need_one_answer_for_a_shared_template_input() {
    let (store, who) = shop(false);
    let input = "install-1:ADMIN_PASSWORD";
    let rules = json!({ "minLength": 12, "format": "email" });
    let awaiting = json!({ "secret": { "awaitInput": input, "rules": rules } });
    set(
        &store,
        &who,
        "production",
        &[
            ("web.env.ADMIN", awaiting.clone()),
            ("db.env.PASSWORD", awaiting),
        ],
    );
    copy(&store, &who, 10, "production", "staging");
    sync_into(&store, &who, ("production", "fix-web"), None);

    for (n, name) in [(11, "staging"), (12, "fix-web")] {
        let deploy =
            serde_json::from_value(json!({ "id": uuid(n), "environment": at(name) })).unwrap();
        let error = store
            .write_trusted(
                &who,
                &ployz_store::Admit::Deploy(deploy),
                &Trusted::default(),
            )
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument);
        let pending = error.details["pending"].as_array().unwrap();
        assert_eq!(pending.len(), 2);
        for item in pending {
            assert_eq!(item["input"], input);
            assert_eq!(item["rules"], rules);
        }
    }
}

#[test]
fn a_secret_the_receiver_lacks_syncs_with_the_value_given_or_without_one() {
    let (store, who) = shop(false);
    let copy = service_id(&store, &who, "fix-web", "web");
    set(
        &store,
        &who,
        "production",
        &[(
            "web.env.TOKEN",
            backend::sealed_secret(&uuid(2), &uuid(3), "TOKEN", 1),
        )],
    );
    set(
        &store,
        &who,
        "fix-web",
        &[
            (
                "web.env.TOKEN",
                backend::sealed_secret(&uuid(9), copy.as_str(), "TOKEN", 2),
            ),
            (
                "web.env.API_KEY",
                backend::sealed_secret(&uuid(9), copy.as_str(), "API_KEY", 3),
            ),
        ],
    );
    service(&store, &who, "fix-web", 5, "api", "api:1");
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "api.env.KEY",
            backend::sealed_secret(&uuid(9), &uuid(5), "KEY", 4),
        )],
    );

    // production has TOKEN: it is never offered. The secrets it lacks are, flagged.
    let review = view(&store, &who);
    assert_eq!(labels(&review), ["api", "api.env.KEY", "web.env.API_KEY"]);
    for label in ["api.env.KEY", "web.env.API_KEY"] {
        let secret = row(&review, label);
        assert_eq!(
            (secret.secret, secret.change, secret.ticked),
            (true, SyncChange::New, true)
        );
        assert_eq!(secret.from, json!({ "secret": true }));
    }
    assert_eq!(
        row(&review, "web.env.API_KEY").text,
        "web API_KEY: secret, value not shown"
    );
    assert!(!row(&review, "api").secret);

    // A value only fills a picked secret the receiver lacks; a pick needs its new node.
    let with = |picks: Option<&[&str]>, row: &SyncRow| SyncChanges {
        values: BTreeMap::from([(row.at.row().clone().into(), sealed(2, 3, "API_KEY", 5))]),
        ..sync(&review, picks)
    };
    for refused in [
        with(None, row(&review, "api")),
        with(
            Some(&["api", "api.env.KEY"]),
            row(&review, "web.env.API_KEY"),
        ),
        sync(&review, Some(&["api.env.KEY"])),
    ] {
        assert_eq!(
            store.write(&who, &refused).unwrap_err().code,
            RpcErrorCode::InvalidArgument,
            "{refused:?}"
        );
    }
    store
        .write(&who, &with(None, row(&review, "web.env.API_KEY")))
        .unwrap();
    assert!(view(&store, &who).rows.is_empty());
    // The value given is set, never shown; the other lands without one, and sending
    // that back keeps it.
    assert_eq!(
        values(&store, &who, "production", "web")["env"]["API_KEY"],
        json!({ "secret": true })
    );
    assert_eq!(
        values(&store, &who, "production", "api")["env"]["KEY"],
        json!({ "secret": false })
    );
    set(
        &store,
        &who,
        "production",
        &[("api.env.KEY", json!({ "secret": false }))],
    );

    // Not set never blocks: Deploy ships without it, and without what reads it, and
    // warns.
    set(
        &store,
        &who,
        "production",
        &[("web.env.KEY_URL", json!("https://${{ api.KEY }}@api"))],
    );
    let id = backend::admit(&store, &who, "production", 3);
    let input = backend::run(&store, &id);
    let env = |input: &Value, n: u8| {
        let id = &input["lineages"][uuid(n)];
        input["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|snapshot| snapshot["serviceId"] == *id)
            .unwrap()["resolvedEnv"]
            .clone()
    };
    let given = backend::client_sealed(&uuid(2), &uuid(3), "API_KEY", 5)["value"].clone();
    assert_eq!(env(&input, 5).get("KEY"), None);
    assert_eq!(env(&input, 3).get("KEY_URL"), None);
    assert_eq!(env(&input, 3)["API_KEY"], given);
    let shipped = store
        .read(&who, &ployz_store::DeploymentQuery { id })
        .unwrap();
    assert_eq!(
        json!(shipped.deployment.warnings),
        json!([
            { "service": "web", "variable": "KEY_URL", "reads": "api.KEY" },
            { "service": "api", "variable": "KEY" },
        ])
    );
    let api = service_id(&store, &who, "production", "api");
    let key = backend::client_sealed(&uuid(2), api.as_str(), "KEY", 6);
    set(
        &store,
        &who,
        "production",
        &[("api.env.KEY", json!({ "secret": key }))],
    );
    let input = deploy(&store, &who, "production", 4);
    // Each Service by its lineage: web's is 3, api's 5. Every secret reaches its
    // Service as the browser sealed it, a template around one unopened too.
    let web = env(&input, 3);
    assert_eq!(
        (&web["TOKEN"], &web["API_KEY"]),
        (
            &backend::client_sealed(&uuid(2), &uuid(3), "TOKEN", 1)["value"],
            &given
        )
    );
    assert_eq!(env(&input, 5)["KEY"], key["value"]);
    assert_eq!(
        web["KEY_URL"],
        json!({ "template": ["https://", key["value"], "@api"] })
    );
}

#[test]
fn a_new_service_arrives_without_its_sizing() {
    let (store, who) = shop(false);
    service(&store, &who, "fix-web", 5, "api", "api:1");
    set(&store, &who, "fix-web", &[("api.replicas", json!(3))]);
    let review = view(&store, &who);
    assert_eq!(labels(&review), ["api"]);
    store.write(&who, &sync(&review, None)).unwrap();
    assert_eq!(
        values(&store, &who, "production", "api")["replicas"],
        json!(1)
    );
}

/// A synced source that turns credentials on brings the Branch's credential; one
/// already on keeps the receiver's own.
#[test]
fn a_synced_source_brings_its_credential_only_where_it_turns_credentials_on() {
    let (store, who) = shop(false);
    let pulls_with = |n: u8| {
        let id = backend::admit(&store, &who, "production", n);
        let runner = ployz_store::RunnerId::parse("runner").unwrap();
        let claimed = store.claim(&id, &runner).unwrap().intent.registry_logins;
        backend::run(&store, &id);
        claimed.into_values().collect::<Vec<_>>()
    };
    let credential = |environment: &str, secret: &str| {
        set(
            &store,
            &who,
            environment,
            &[(
                "web.registryCredential",
                ployz_store::testing::sealed_login(secret),
            )],
        );
    };
    credential("fix-web", "branch-token");
    sync_into(
        &store,
        &who,
        ("fix-web", "production"),
        Some(&["web.source"]),
    );
    assert_eq!(pulls_with(1), [ployz_store::testing::login("branch-token")]);

    credential("production", "own-token");
    set(&store, &who, "fix-web", &[("web.image", json!("web:2"))]);
    sync_into(
        &store,
        &who,
        ("fix-web", "production"),
        Some(&["web.source"]),
    );
    assert_eq!(values(&store, &who, "production", "web")["image"], "web:2");
    assert_eq!(pulls_with(2), [ployz_store::testing::login("own-token")]);
}

#[test]
fn a_config_file_syncs_as_one_row_and_a_conflict_replaces_the_whole_file() {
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
    service(&store, &who, "production", 3, "web", "web:1");
    let config = |name: &str| ployz_core::ConfigName::parse(name).unwrap();
    let file = |name: &str| ployz_core::ConfigFileName::parse(name).unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse(uuid(10)).unwrap(),
                environment: at("production"),
                name: config("sentry"),
                mounts: vec![ployz_store::ConfigMountAt {
                    service: ServiceName::parse("web").unwrap(),
                    dir: "/etc/sentry".into(),
                }],
            },
        )
        .unwrap();
    let put = |environment: &str, path: &str, content: &str| {
        store
            .write(
                &who,
                &ployz_store::PutConfigFile {
                    environment: at(environment),
                    config: config("sentry"),
                    file: file(path),
                    content: content.into(),
                    mode: None,
                    uid: None,
                    gid: None,
                },
            )
            .unwrap();
    };
    put("production", "a.yml", "one\ntwo\nthree\n");
    copy(&store, &who, 9, "production", "fix-web");
    assert!(view(&store, &who).rows.is_empty());

    put("fix-web", "a.yml", "one\ntwo\nthree\nfour\n");
    put("fix-web", "conf.d/b.yml", "b\n");
    put("production", "a.yml", "zero\ntwo\nthree\n");
    let review = view(&store, &who);
    let mut rows: Vec<(String, SyncChange)> = review
        .rows
        .iter()
        .map(|row| (row.at.row().to_string(), row.change))
        .collect();
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        rows,
        [
            (format!("{}:files.a.yml", uuid(10)), SyncChange::Edited),
            (format!("{}:files.conf.d/b.yml", uuid(10)), SyncChange::New),
        ]
    );

    store.write(&who, &sync(&review, None)).unwrap();
    let contents = store
        .read(
            &who,
            &ployz_store::ConfigItemQuery {
                environment: at("production"),
                config: config("sentry").into(),
            },
        )
        .unwrap()
        .contents;
    assert_eq!(contents[&file("a.yml")], "one\ntwo\nthree\nfour\n");
    assert_eq!(contents[&file("conf.d/b.yml")], "b\n");
    assert!(view(&store, &who).rows.is_empty());
}

/// `web.env.API_KEY` of `production` sealed in the browser, holding ciphertext `n`.
fn api_key(n: u8) -> SecretValue {
    sealed(2, 3, "API_KEY", n)
}

/// A value sealed in the browser for variable `key` of Service `service` in
/// Environment `environment`, holding ciphertext `n`.
fn sealed(environment: u8, service: u8, key: &str, n: u8) -> SecretValue {
    let value = backend::client_sealed(&uuid(environment), &uuid(service), key, n);
    serde_json::from_value(value).unwrap()
}

#[test]
fn a_value_sealed_in_the_browser_fills_a_secret_only_sealed_for_it() {
    let (store, who) = shop(false);
    let copy = service_id(&store, &who, "fix-web", "web");
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "web.env.API_KEY",
            backend::sealed_secret(&uuid(9), copy.as_str(), "API_KEY", 1),
        )],
    );
    service(&store, &who, "fix-web", 5, "api", "api:1");
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "api.env.KEY",
            backend::sealed_secret(&uuid(9), &uuid(5), "KEY", 1),
        )],
    );
    let review = view(&store, &who);
    let with = |picks: Option<&[&str]>, label: &str, value: SecretValue| SyncChanges {
        values: BTreeMap::from([(row(&review, label).at.row().clone().into(), value)]),
        ..sync(&review, picks)
    };
    let refused = |changes: SyncChanges, why: &str| {
        let error = store.write(&who, &changes).unwrap_err();
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
        assert!(error.message.contains(why), "{error:?}");
        assert!(!format!("{error:?}").contains("AAAA"), "{error:?}");
    };
    for (value, why) in [
        (sealed(9, 3, "API_KEY", 1), "sealed for another Environment"),
        (sealed(2, 3, "TOKEN", 1), "sealed for another variable"),
        (sealed(2, 4, "API_KEY", 1), "sealed for another Service"),
    ] {
        refused(
            with(Some(&["web.env.API_KEY"]), "web.env.API_KEY", value),
            why,
        );
    }
    // A new Service has no ID in the receiver yet to seal for.
    refused(
        with(
            Some(&["api", "api.env.KEY"]),
            "api.env.KEY",
            sealed(2, 5, "KEY", 1),
        ),
        "isn't there yet",
    );
    let synced = store
        .write(
            &who,
            &with(Some(&["web.env.API_KEY"]), "web.env.API_KEY", api_key(1)),
        )
        .unwrap();
    assert!(!format!("{synced:?}").contains("AAAA"), "{synced:?}");
    assert_eq!(
        values(&store, &who, "production", "web")["env"]["API_KEY"],
        json!({ "secret": true })
    );
    assert_eq!(labels(&view(&store, &who)), ["api", "api.env.KEY"]);
}

#[test]
fn a_value_sealed_for_one_environment_arrives_not_set_in_a_copy_of_it() {
    let (store, who) = shop(false);
    let value = backend::client_sealed(&uuid(2), &uuid(3), "API_KEY", 1);
    set(
        &store,
        &who,
        "production",
        &[("web.env.API_KEY", json!({ "secret": value }))],
    );
    assert_eq!(
        values(&store, &who, "production", "web")["env"]["API_KEY"],
        json!({ "secret": true })
    );
    copy(&store, &who, 10, "production", "fix-two");
    assert_eq!(
        values(&store, &who, "fix-two", "web")["env"]["API_KEY"],
        json!({ "secret": false })
    );
    // A value the Copy sealed for its own web stays through production's next Deploy.
    let copy = store
        .read(
            &who,
            &ServiceQuery {
                environment: at("fix-two"),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap()
        .service
        .service
        .id;
    let own = backend::client_sealed(&uuid(10), copy.as_str(), "API_KEY", 2);
    set(
        &store,
        &who,
        "fix-two",
        &[("web.env.API_KEY", json!({ "secret": own }))],
    );
    set(&store, &who, "production", &[("web.env.PLAIN", json!("2"))]);
    deploy(&store, &who, "production", 3);
    assert_eq!(
        values(&store, &who, "fix-two", "web")["env"]["API_KEY"],
        json!({ "secret": true })
    );
}

/// The ID of Service `name` in `environment`: its own, not its lineage.
fn service_id(store: &ConfigStore, who: &Actor, environment: &str, name: &str) -> ServiceLineageId {
    store
        .read(
            who,
            &ServiceQuery {
                environment: at(environment),
                service: ServiceName::parse(name).unwrap(),
            },
        )
        .unwrap()
        .service
        .service
        .id
}

/// Where a Sync from fix-web into production lands `rows`.
fn sync_targets(
    store: &ConfigStore,
    who: &Actor,
    rows: &[&str],
) -> Result<SealingTargetsView, RpcError> {
    store.read(
        who,
        &SealingTargetsQuery::Sync {
            from: at("fix-web"),
            into: at("production"),
            rows: rows.iter().map(|row| (*row).into()).collect(),
        },
    )
}

#[test]
fn sealing_targets_resolve_each_row_as_the_sync_does_to_the_receiver_s_own_service() {
    let (store, who) = shop(false);
    // fix-web's web is an Own Copy: its own ID, web's lineage.
    let copy = service_id(&store, &who, "fix-web", "web");
    assert_ne!(copy.as_str(), uuid(3));
    let edit = store
        .read(
            &who,
            &SealingTargetsQuery::Edit {
                environment: at("fix-web"),
            },
        )
        .unwrap();
    let SealingTargetsView::Edit { services, .. } = &edit else {
        panic!("{edit:?}");
    };
    let web = services
        .iter()
        .find(|service| service.name.as_str() == "web")
        .unwrap();
    assert_eq!(web.service.unwrap().to_string(), copy.as_str());
    // production calls web site now: the row is web.env.API_KEY in fix-web and
    // site.env.API_KEY in production, and lands in production's site.
    store
        .write(
            &who,
            &RenameService {
                environment: at("production"),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("site").unwrap(),
            },
        )
        .unwrap();
    set(
        &store,
        &who,
        "fix-web",
        &[
            (
                "web.env.API_KEY",
                backend::sealed_secret(&uuid(9), copy.as_str(), "API_KEY", 1),
            ),
            ("web.image", json!("web:2")),
        ],
    );
    let review = view(&store, &who);
    let api_key = row(&review, "web.env.API_KEY").at.row().clone();
    for asked in ["web.env.API_KEY", "site.env.API_KEY", &api_key.to_string()] {
        let targets = sync_targets(&store, &who, &[asked]).unwrap();
        let SealingTargetsView::Sync {
            organization,
            into,
            values,
        } = targets
        else {
            panic!("{targets:?}");
        };
        assert_eq!(organization, "org");
        assert_eq!(into.name.as_str(), "production");
        assert_eq!(values.len(), 1, "{values:?}");
        assert_eq!(values[0].asked, asked.into());
        assert_eq!(values[0].row, api_key);
        assert_eq!(values[0].service.to_string(), uuid(3));
        assert_eq!(values[0].key, "API_KEY");
    }
    let refused = |rows: &[&str], code: RpcErrorCode, why: &str| {
        let error = sync_targets(&store, &who, rows).unwrap_err();
        assert_eq!(error.code, code, "{error:?}");
        assert!(error.message.contains(why), "{error:?}");
    };
    refused(
        &["web.source"],
        RpcErrorCode::InvalidArgument,
        "isn't a secret",
    );
    refused(&["web.env.NOPE"], RpcErrorCode::NotFound, "No row named");
    // A new Service's secret has no Service in the receiver to seal for yet.
    service(&store, &who, "fix-web", 5, "api", "api:1");
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "api.env.KEY",
            backend::sealed_secret(&uuid(9), &uuid(5), "KEY", 1),
        )],
    );
    let error = sync_targets(&store, &who, &["api.env.KEY"]).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert_eq!(
        error.message,
        "api.env.KEY: its Service isn't there yet, so nothing can be sealed for it"
    );
    assert_eq!(
        error.details["next"],
        json!(
            "sync without --value first, then ployz set api.env.KEY --secret --env production --project shop"
        )
    );
}

#[test]
fn plain_text_for_a_synced_secret_is_refused_and_an_old_cli_is_told_to_update() {
    let (store, who) = shop(false);
    let copy = service_id(&store, &who, "fix-web", "web");
    let with_value = |label: &str| {
        let review = view(&store, &who);
        SyncChanges {
            values: BTreeMap::from([(label.into(), "plain-value".into())]),
            ..sync(&review, Some(&[label]))
        }
    };
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "web.env.TOKEN",
            backend::sealed_secret(&uuid(9), copy.as_str(), "TOKEN", 1),
        )],
    );
    let cli = Trusted {
        from_cli: true,
        ..Trusted::default()
    };
    let error = store
        .write_trusted(&who, &with_value("web.env.TOKEN"), &cli)
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Unsupported, "{error:?}");
    assert_eq!(error.message, "TOKEN: update ployz to set a Sealed value.");
    assert_eq!(error.details["next"], "curl -fsSL https://ployz.sh | sh");
    assert!(!format!("{error:?}").contains("plain-value"), "{error:?}");
    // From anyone else, plain text is refused too: a value arrives only sealed.
    let error = store.write(&who, &with_value("web.env.TOKEN")).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    assert!(error.message.contains("sealed on your device"), "{error:?}");
    assert!(!format!("{error:?}").contains("plain-value"), "{error:?}");
    assert_eq!(
        values(&store, &who, "production", "web")["env"]["TOKEN"],
        Value::Null
    );
}

#[test]
fn the_refusal_of_a_synced_secret_s_plain_text_is_pinned_for_the_cli_and_for_anyone_else() {
    let (store, who) = shop(false);
    let copy = service_id(&store, &who, "fix-web", "web");
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "web.env.TOKEN",
            backend::sealed_secret(&uuid(9), copy.as_str(), "TOKEN", 1),
        )],
    );
    let review = view(&store, &who);
    let with_value = SyncChanges {
        values: BTreeMap::from([("web.env.TOKEN".into(), "plain-value".into())]),
        ..sync(&review, Some(&["web.env.TOKEN"]))
    };
    let cli = Trusted {
        from_cli: true,
        ..Trusted::default()
    };
    let error = store.write_trusted(&who, &with_value, &cli).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str(), error.details),
        (
            RpcErrorCode::Unsupported,
            "TOKEN: update ployz to set a Sealed value.",
            json!({
                "variable": "TOKEN",
                "next": "curl -fsSL https://ployz.sh | sh",
                "follow_up": { "kind": "update_client", "beta": false },
            }),
        )
    );
    let error = store.write(&who, &with_value).unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str(), error.details),
        (
            RpcErrorCode::InvalidArgument,
            "web.env.TOKEN: secrets are sealed on your device",
            json!({ "row": "00000000-0000-4000-8000-000000000003:variables.TOKEN" }),
        )
    );
}

/// A row that changed on either side since the compare was read stops alone: the
/// rest land, and the next compare offers it as it is now.
#[test]
fn a_row_that_moved_since_the_compare_clashes_and_the_rest_land() {
    let (store, who) = shop(false);
    set(
        &store,
        &who,
        "fix-web",
        &[("web.env.A", json!("1")), ("web.env.B", json!("2"))],
    );
    let review = view(&store, &who);
    assert_eq!(row(&review, "web.env.A").text, "web A 1");
    set(&store, &who, "fix-web", &[("web.env.A", json!("3"))]);
    let synced = store.write(&who, &sync(&review, None)).unwrap();
    let landed: Vec<String> = synced.landed.iter().map(|row| row.at.to_string()).collect();
    assert_eq!(landed, ["web.env.B"]);
    assert_eq!(synced.clashed.len(), 1, "{synced:?}");
    let now = synced.clashed[0].now.as_ref().unwrap();
    assert_eq!(now.text, "web A 3");
    let web = values(&store, &who, "production", "web");
    assert_eq!(
        (&web["env"]["A"], &web["env"]["B"]),
        (&Value::Null, &json!("2"))
    );

    // The receiver moving clashes too, and the retry shows both sides.
    let review = view(&store, &who);
    set(&store, &who, "production", &[("web.env.A", json!("0"))]);
    let synced = store.write(&who, &sync(&review, None)).unwrap();
    assert!(synced.landed.is_empty(), "{synced:?}");
    let now = synced.clashed[0].now.as_ref().unwrap();
    assert_eq!(
        (now.change, now.text.as_str()),
        (SyncChange::Edited, "web A 0 → 3")
    );
    store.write(&who, &sync(&view(&store, &who), None)).unwrap();
    assert_eq!(
        values(&store, &who, "production", "web")["env"]["A"],
        json!("3")
    );
}

/// A new node's rows need the node: one alone is refused, and a node that moved
/// since takes its rows with it.
#[test]
fn a_new_node_s_rows_ride_with_it() {
    let (store, who) = shop(false);
    service(&store, &who, "fix-web", 5, "api", "api:1");
    set(&store, &who, "fix-web", &[("api.env.X", json!("1"))]);
    let review = view(&store, &who);
    assert_eq!(row(&review, "api").text, "Service api");
    assert_eq!(
        row(&review, "api.env.X").requires.as_ref(),
        Some(row(&review, "api").at.row())
    );
    let refused = store
        .write(&who, &sync(&review, Some(&["api.env.X"])))
        .unwrap_err();
    assert_eq!(
        (refused.code, refused.message.as_str()),
        (
            RpcErrorCode::InvalidArgument,
            "api.env.X is part of a new node: tick the node too"
        )
    );
    set(&store, &who, "fix-web", &[("api.image", json!("api:2"))]);
    let synced = store.write(&who, &sync(&review, None)).unwrap();
    assert!(synced.landed.is_empty(), "{synced:?}");
    assert_eq!(synced.clashed.len(), 2, "{synced:?}");
    assert_eq!(services(&store, &who, "production"), ["db", "web"]);
    sync_into(&store, &who, ("fix-web", "production"), None);
    let api = values(&store, &who, "production", "api");
    assert_eq!(
        (&api["image"], &api["env"]["X"]),
        (&json!("api:2"), &json!("1"))
    );
}

/// A secret moves by name only: the compare, the request and the answer never hold
/// its sealed bytes, and it lands Not set unless a value sealed for the receiver
/// comes with it.
#[test]
fn a_secret_never_carries_its_sealed_bytes() {
    let (store, who) = shop(false);
    let copy = service_id(&store, &who, "fix-web", "web");
    let ciphertext = backend::client_sealed(&uuid(9), copy.as_str(), "TOKEN", 7)["value"]["sealed"]
        .as_str()
        .unwrap()
        .to_owned();
    set(
        &store,
        &who,
        "fix-web",
        &[(
            "web.env.TOKEN",
            backend::sealed_secret(&uuid(9), copy.as_str(), "TOKEN", 7),
        )],
    );
    let review = view(&store, &who);
    let changes = sync(&review, None);
    let synced = store.write(&who, &changes).unwrap();
    for shown in [
        serde_json::to_string(&review).unwrap(),
        serde_json::to_string(&changes).unwrap(),
        serde_json::to_string(&synced).unwrap(),
    ] {
        assert!(!shown.contains(&ciphertext), "{shown}");
    }
    assert_eq!(
        values(&store, &who, "production", "web")["env"]["TOKEN"],
        json!({ "secret": false })
    );
}
