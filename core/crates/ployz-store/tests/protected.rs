#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Protected Environments, on SQLite and on Postgres (see `backend`): where Cloud says an
//! Environment's protection asks the caller, every write that ships asks an admin, and
//! no write saves it a new repository or deploy branch, however it was staged.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::ServiceGitAccess;
use ployz_core::{RpcError, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, Approval, ApprovalDigest, AuthorizedRepository, Change, ConfigStore, CreateEnvironment,
    CreateGitService, CreateProject, CreateService, DiffQuery, Edit, EnvironmentId,
    EnvironmentName, EnvironmentRef, OrganizationId, Permission, Principal, ProjectId, ProjectName,
    Protection, Publish, Published, ServiceLineageId, SettingPath, SyncChanges, SyncQuery, Trusted,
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

/// Cloud's evidence for `acme/web` and `acme/docs`, each with a `dev` branch.
fn acme() -> Trusted {
    let repository = |name: &str, n| AuthorizedRepository {
        repository: backend::repo_name(name),
        repository_id: backend::repo_id(n),
        access: ServiceGitAccess::GithubInstallation { installation_id: 7 },
        default_branch: backend::git_branch("main"),
        branches: vec![backend::git_branch("dev")],
    };
    Trusted {
        repositories: vec![repository("acme/web", 11), repository("acme/docs", 12)],
        ..ployz_store::Trusted::default()
    }
}

/// Project `shop`: Default `production` runs Git Service `web` from `acme/web`'s `main`,
/// published, beside an empty `staging`.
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
    store
        .write_trusted(
            &who,
            &CreateGitService {
                id: ServiceLineageId::parse(uuid(3)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                repository: backend::repo_name("acme/web"),
                branch: None,
            },
            &acme(),
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::Command::Publish(ployz_store::Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            }),
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(4)).unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    (store, who)
}

// Catches a protected member's Device signing an automatic deploy rule into a Deploy that
// waits for an owner or admin, who never sees it.
#[test]
fn a_staged_rule_read_says_whether_an_owner_or_admin_decides_the_readers_deploy() {
    let (store, who) = shop();
    let who = person(&who);
    let decides = |trusted: &Trusted| {
        let view: ployz_store::RuleView = store
            .read_trusted(
                &who,
                &ployz_store::RuleQuery {
                    environment: at("production"),
                    staged: true,
                },
                trusted,
            )
            .unwrap();
        view.protector_decides
    };

    assert_eq!(decides(&acme_as(false)), Some(true));
    assert_eq!(decides(&acme_as(true)), Some(false));
    assert_eq!(decides(&protectors_token()), Some(false));
}

/// `who` as a person, rather than the Store's own automation.
fn person(who: &Actor) -> Actor {
    Actor {
        principal: Some(Principal::parse("nick").unwrap()),
        ..who.clone()
    }
}

fn fix_web(store: &ConfigStore, who: &Actor) {
    store
        .write_trusted(
            who,
            &ployz_store::CreateEnvironment {
                id: EnvironmentId::parse(uuid(5)).unwrap(),
                project: None,
                name: EnvironmentName::parse("fix-web").unwrap(),
                region: None,
                from: Some(EnvironmentName::parse("production").unwrap()),
            },
            &acme_as(false),
        )
        .unwrap();
}

/// The permissions Cloud found the caller holds: every one, or every one but protecting.
fn holding(protects: bool) -> Option<BTreeSet<Permission>> {
    Some(
        Permission::ALL
            .iter()
            .copied()
            .filter(|permission| protects || *permission != Permission::EnvironmentsProtect)
            .collect(),
    )
}

/// Production, Protected by the Organization's rules.
fn production_id() -> EnvironmentId {
    EnvironmentId::parse(uuid(2)).unwrap()
}

/// Cloud's evidence for `acme`, for a caller who holds `environments:protect` or not:
/// production is Protected, and its protection asks one who doesn't.
fn acme_as(protects: bool) -> Trusted {
    let asks = if protects {
        Protection::Unasked
    } else {
        Protection::Asks
    };
    Trusted {
        permissions: holding(protects),
        protection: [(production_id(), asks)].into(),
        ..acme()
    }
}

/// [`acme_as`], once no rule protects any Environment.
fn unprotected(protects: bool) -> Trusted {
    Trusted {
        protection: BTreeMap::new(),
        ..acme_as(protects)
    }
}

/// Stage `changes` in `environment`; a change without a value unsets its path.
fn edit(
    store: &ConfigStore,
    who: &Actor,
    environment: &str,
    changes: &[(&str, Option<Value>)],
    protects: bool,
) -> Result<(), RpcError> {
    let changes = changes
        .iter()
        .map(|(path, value)| {
            let path = SettingPath::parse(path).unwrap();
            match value {
                Some(value) => Change::Set {
                    path,
                    value: value.clone(),
                },
                None => Change::Unset { path },
            }
        })
        .collect();
    let edit = Edit {
        environment: at(environment),
        expect: None,
        changes,
    };
    store
        .write_trusted(who, &edit, &acme_as(protects))
        .map(drop)
}

/// Sync everything fix-web changed into production.
fn sync_up(store: &ConfigStore, who: &Actor, protects: bool) -> Result<(), RpcError> {
    sync_as(store, who, &acme_as(protects))
}

fn sync_as(store: &ConfigStore, who: &Actor, trusted: &Trusted) -> Result<(), RpcError> {
    let view = store
        .read(
            who,
            &SyncQuery {
                from: at("fix-web"),
                into: at("production"),
            },
        )
        .unwrap();
    store
        .write_trusted(
            who,
            &SyncChanges {
                from: at("fix-web"),
                into: at("production"),
                rows: view.ticked(),
                values: BTreeMap::new(),
            },
            trusted,
        )
        .map(drop)
}

fn publish(
    store: &ConfigStore,
    who: &Actor,
    environment: &str,
    protects: bool,
) -> Result<Published, RpcError> {
    publish_as(store, who, environment, &acme_as(protects))
}

fn publish_as(
    store: &ConfigStore,
    who: &Actor,
    environment: &str,
    trusted: &Trusted,
) -> Result<Published, RpcError> {
    store.write_trusted(
        who,
        &Publish {
            environment: at(environment),
            ..Publish::default()
        },
        trusted,
    )
}

/// Assert `refused` asks an admin to approve `what` in Protected production, and
/// return Cloud's evidence for a caller without `environments:protect` holding that
/// approval.
fn admin_approved(refused: RpcError, what: &str) -> Trusted {
    assert_eq!(refused.code, RpcErrorCode::from("approval_required"));
    assert_eq!(
        refused.message,
        format!("production is Protected; an admin must approve this {what}.")
    );
    assert_eq!(refused.details["protected"], json!(true));
    assert!(refused.details["effects"].is_array());
    let version = refused.details["diff"]["version"].as_str().unwrap();
    let approval = refused.details["approval"].as_str().unwrap();
    assert!(approval.starts_with(&format!("{version}:")), "{approval}");
    Trusted {
        approval: Approval::Approved(ApprovalDigest::parse(approval).unwrap()),
        ..acme_as(false)
    }
}

fn assert_forbidden<T: std::fmt::Debug>(result: Result<T, RpcError>, details: Value) {
    let error = result.unwrap_err();
    assert_eq!(error.code, RpcErrorCode::from("forbidden"));
    assert_eq!(error.message, "Needs environments:protect");
    let mut expected = json!({"permission": "environments:protect"});
    expected
        .as_object_mut()
        .unwrap()
        .extend(details.as_object().unwrap().clone());
    assert_eq!(error.details, expected);
}

/// Production's staged value at `path`.
fn production(store: &ConfigStore, who: &Actor, path: &str) -> Value {
    store
        .read(
            who,
            &ployz_store::EnvironmentQuery {
                environment: at("production"),
                path: Some(SettingPath::parse(path).unwrap()),
                all: false,
            },
        )
        .unwrap()
        .settings
        .remove(0)
        .value
}

#[test]
fn a_repository_synced_into_protected_production_needs_environments_protect() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    edit(
        &store,
        &who,
        "fix-web",
        &[("web.repository", Some(json!("acme/docs")))],
        false,
    )
    .unwrap();

    assert_forbidden(sync_up(&store, &who, false), json!({"services": ["web"]}));
    assert_eq!(
        production(&store, &who, "web.repository"),
        json!("acme/web")
    );

    sync_up(&store, &who, true).unwrap();
    assert!(publish(&store, &who, "production", true).unwrap().created);
}

#[test]
fn a_git_service_synced_into_protected_production_needs_environments_protect() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    store
        .write_trusted(
            &who,
            &CreateGitService {
                id: ServiceLineageId::parse(uuid(7)).unwrap(),
                environment: at("fix-web"),
                name: ServiceName::parse("docs").unwrap(),
                repository: backend::repo_name("acme/docs"),
                branch: Some(backend::git_branch("dev")),
            },
            &acme_as(false),
        )
        .unwrap();

    assert_forbidden(sync_up(&store, &who, false), json!({"services": ["docs"]}));
    sync_up(&store, &who, true).unwrap();
}

#[test]
fn a_protected_services_branch_needs_environments_protect() {
    let (store, system) = shop();
    let who = person(&system);
    let dev = [("web.branch", Some(json!("dev")))];

    assert_forbidden(
        edit(&store, &who, "production", &dev, false),
        json!({"services": ["web"]}),
    );
    edit(&store, &who, "production", &dev, true).unwrap();
}

#[test]
fn unsetting_a_protected_services_repository_needs_environments_protect() {
    let (store, system) = shop();
    let who = person(&system);
    let image = [
        ("web.repository", None),
        ("web.image", Some(json!("web:2"))),
    ];

    assert_forbidden(
        edit(&store, &who, "production", &image, false),
        json!({"services": ["web"]}),
    );
    edit(&store, &who, "production", &image, true).unwrap();
}

#[test]
fn restoring_an_old_branch_from_history_needs_environments_protect() {
    let (store, system) = shop();
    edit(
        &store,
        &system,
        "production",
        &[("web.branch", Some(json!("dev")))],
        true,
    )
    .unwrap();
    publish(&store, &system, "production", true).unwrap();
    let who = person(&system);
    let query = ployz_store::HistoryPreviewQuery {
        environment: at("production"),
        revision: ployz_store::Revision(1),
        action: ployz_store::HistoryAction::Restore,
        change: None,
    };
    let restore = |protects| {
        let preview = store.read(&who, &query).unwrap();
        store.write_trusted(
            &who,
            &ployz_store::StageHistory {
                environment: at("production"),
                revision: query.revision,
                action: query.action,
                change: None,
                version: preview.version,
                accept_overwrite: true,
            },
            &acme_as(protects),
        )
    };

    assert_forbidden(restore(false), json!({"services": ["web"]}));
    assert_eq!(production(&store, &who, "web.branch"), json!("dev"));
    restore(true).unwrap();
    assert_eq!(production(&store, &who, "web.branch"), json!("main"));
}

#[test]
fn a_source_staged_before_protecting_still_publishes_only_for_environments_protect() {
    let (store, system) = shop();
    let who = person(&system);
    store
        .write_trusted(
            &who,
            &Edit {
                environment: at("production"),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.branch").unwrap(),
                    value: json!("dev"),
                }],
            },
            &unprotected(false),
        )
        .unwrap();

    assert_forbidden(
        publish(&store, &who, "production", false),
        json!({"services": ["web"]}),
    );
    assert!(publish(&store, &who, "production", true).unwrap().created);
}

#[test]
fn a_save_into_protected_production_asks_an_admin_even_when_cloud_requires_nothing() {
    let (store, system) = shop();
    let who = person(&system);
    store
        .write_trusted(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: at("production"),
                name: ServiceName::parse("api").unwrap(),
                image: Some("api:1".into()),
                template: None,
            },
            &acme_as(false),
        )
        .unwrap();

    let refused = publish(&store, &who, "production", false).unwrap_err();
    let approved = admin_approved(refused, "deploy");
    assert!(
        publish_as(&store, &who, "production", &approved)
            .unwrap()
            .created
    );
    assert!(
        publish(&store, &who, "production", false).is_ok(),
        "a resave asks nothing"
    );

    edit(
        &store,
        &who,
        "production",
        &[("api.replicas", Some(json!(2)))],
        false,
    )
    .unwrap();
    assert!(publish(&store, &who, "production", true).unwrap().created);
}

#[test]
fn a_yes_to_a_first_save_asks_again_once_its_draft_is_discarded() {
    let (store, system) = shop();
    let who = person(&system);
    let staging_asks = Trusted {
        protection: [(EnvironmentId::parse(uuid(4)).unwrap(), Protection::Asks)].into(),
        ..acme_as(false)
    };
    store
        .write_trusted(
            &who,
            &CreateService {
                id: ServiceLineageId::parse(uuid(6)).unwrap(),
                environment: at("staging"),
                name: ServiceName::parse("api").unwrap(),
                image: Some("api:1".into()),
                template: None,
            },
            &acme_as(false),
        )
        .unwrap();
    let asked = publish_as(&store, &who, "staging", &staging_asks).unwrap_err();
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    store
        .write_trusted(
            &who,
            &ployz_store::Discard {
                environment: at("staging"),
                target: None,
                path: None,
                version: None,
            },
            &acme_as(false),
        )
        .unwrap();

    let carrying = |refused: &RpcError| Trusted {
        approval: Approval::Approved(
            ApprovalDigest::parse(refused.details["approval"].as_str().unwrap()).unwrap(),
        ),
        ..staging_asks.clone()
    };
    let stale = publish_as(&store, &who, "staging", &carrying(&asked)).unwrap_err();
    assert_eq!(
        stale.code,
        RpcErrorCode::from("approval_required"),
        "{stale:?}"
    );
    assert_ne!(stale.details["approval"], asked.details["approval"]);
    // A yes to the Save as it stands, or none, saves nothing, as before.
    let matching = publish_as(&store, &who, "staging", &carrying(&stale)).unwrap();
    assert_eq!(matching.saved, None);
    assert_eq!(
        publish_as(&store, &who, "staging", &staging_asks)
            .unwrap()
            .saved,
        None
    );
}

/// Cloud's evidence for a token of someone who can protect, whose grant leaves
/// `environments:protect` out: an owner's or admin's Deploy token.
fn protectors_token() -> Trusted {
    Trusted {
        protection: [(production_id(), Protection::Exempt)].into(),
        ..acme_as(false)
    }
}

#[test]
fn a_protectors_token_saves_and_syncs_into_protected_production_unasked() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    edit(
        &store,
        &who,
        "fix-web",
        &[("web.env.FLAG", Some(json!("on")))],
        false,
    )
    .unwrap();

    sync_as(&store, &who, &protectors_token()).unwrap();
    assert_eq!(production_env(&store, &who), Some(json!("on")));
    assert!(
        publish_as(&store, &who, "production", &protectors_token())
            .unwrap()
            .created
    );
}

#[test]
fn a_protectors_token_still_cannot_sync_a_repository_into_protected_production() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    edit(
        &store,
        &who,
        "fix-web",
        &[("web.repository", Some(json!("acme/docs")))],
        false,
    )
    .unwrap();

    assert_forbidden(
        sync_as(&store, &who, &protectors_token()),
        json!({"services": ["web"]}),
    );
    assert_eq!(
        production(&store, &who, "web.repository"),
        json!("acme/web")
    );
}

/// Production's staged `web.env.FLAG`, if any.
fn production_env(store: &ConfigStore, who: &Actor) -> Option<Value> {
    let query = ployz_store::EnvironmentQuery {
        environment: at("production"),
        path: Some(SettingPath::parse("web.env.FLAG").unwrap()),
        all: false,
    };
    let settings = store.read(who, &query).ok()?.settings;
    settings.into_iter().next().map(|setting| setting.value)
}

#[test]
fn a_sync_approval_covers_only_the_changes_it_reviewed() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    edit(
        &store,
        &who,
        "fix-web",
        &[("web.env.FLAG", Some(json!("on")))],
        false,
    )
    .unwrap();
    let before = store
        .read(
            &who,
            &DiffQuery {
                environment: at("production"),
            },
        )
        .unwrap()
        .version;

    let refused = sync_up(&store, &who, false).unwrap_err();
    let approval = refused.details["approval"].as_str().unwrap().to_owned();
    assert!(approval.starts_with(&format!("{before}:")), "{approval}");
    let approved = admin_approved(refused, "sync");

    edit(
        &store,
        &who,
        "fix-web",
        &[("web.env.FLAG", Some(json!("off")))],
        false,
    )
    .unwrap();
    let changed = sync_as(&store, &who, &approved).unwrap_err();
    assert_eq!(changed.code, RpcErrorCode::from("approval_required"));
    assert_ne!(changed.details["approval"], json!(approval));
    assert!(production_env(&store, &who).is_none());

    sync_as(&store, &who, &admin_approved(changed, "sync")).unwrap();
    assert_eq!(production_env(&store, &who), Some(json!("off")));
}

#[test]
fn a_sync_into_protected_production_asks_an_admin_and_stages_nothing_until_approved() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    edit(
        &store,
        &who,
        "fix-web",
        &[("web.env.FLAG", Some(json!("on")))],
        false,
    )
    .unwrap();

    let refused = sync_up(&store, &who, false).unwrap_err();
    assert!(production_env(&store, &who).is_none());
    let approved = admin_approved(refused, "sync");
    sync_as(&store, &who, &approved).unwrap();
    assert_eq!(production_env(&store, &who), Some(json!("on")));
}

#[test]
fn cloud_itself_and_an_unprotected_environment_save_any_branch() {
    let (store, system) = shop();
    fix_web(&store, &system);
    edit(
        &store,
        &system,
        "fix-web",
        &[("web.repository", Some(json!("acme/docs")))],
        true,
    )
    .unwrap();
    sync_up(&store, &system, true).unwrap();
    assert!(
        publish(&store, &system, "production", true)
            .unwrap()
            .created
    );

    let who = person(&system);
    store
        .write_trusted(
            &who,
            &Edit {
                environment: at("production"),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.branch").unwrap(),
                    value: json!("dev"),
                }],
            },
            &unprotected(false),
        )
        .unwrap();
    assert!(
        publish_as(&store, &who, "production", &unprotected(false))
            .unwrap()
            .created
    );
}

#[test]
fn removing_a_project_with_a_protected_environment_needs_environments_protect() {
    let remove = |store: &ConfigStore, who: &Actor, trusted: &Trusted| {
        store.write_trusted(
            who,
            &ployz_store::Remove {
                project: ProjectName::parse("shop").unwrap(),
                environment: None,
                version: None,
                accept_volume_loss: BTreeMap::new(),
                every_copy: BTreeMap::new(),
            },
            trusted,
        )
    };
    let (store, system) = shop();
    let who = person(&system);

    let refused = remove(&store, &who, &acme_as(false)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::from("forbidden"));
    assert_eq!(refused.message, "Needs environments:protect");
    assert_eq!(
        refused.details,
        json!({"permission": "environments:protect", "protected": ["production"]})
    );
    let unprotected = remove(&store, &who, &unprotected(false));
    assert!(passed(&unprotected), "{unprotected:?}");

    let (store, system) = shop();
    let admin = remove(&store, &person(&system), &acme_as(true));
    assert!(passed(&admin), "{admin:?}");
}

/// Whether `result` got past the protection check, refused or not for another reason.
fn passed<T>(result: &Result<T, RpcError>) -> bool {
    result.as_ref().map_or_else(
        |error| error.code != RpcErrorCode::from("forbidden"),
        |_| true,
    )
}

#[test]
fn a_yes_to_a_sync_asks_again_once_production_is_unprotected() {
    let (store, system) = shop();
    let who = person(&system);
    fix_web(&store, &who);
    edit(
        &store,
        &who,
        "fix-web",
        &[("web.env.FLAG", Some(json!("on")))],
        false,
    )
    .unwrap();
    let approved = admin_approved(sync_up(&store, &who, false).unwrap_err(), "sync");
    let approved = Trusted {
        protection: BTreeMap::new(),
        ..approved
    };

    let stale = sync_as(&store, &who, &approved).unwrap_err();
    assert_eq!(stale.code, RpcErrorCode::from("approval_required"));
    assert_eq!(stale.message, "A human must approve this sync first.");
    assert!(production_env(&store, &who).is_none());
    // Without a yes, nothing asks there now.
    sync_as(&store, &who, &unprotected(false)).unwrap();
    assert_eq!(production_env(&store, &who), Some(json!("on")));
}
