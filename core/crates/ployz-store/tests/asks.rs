#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::ServiceGitAccess;
use ployz_core::{RpcError, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, Approval, ApprovalDigest, AskOrAllow, AskSetting, AuthorizedRepository, Change,
    ConfigStore, CreateEnvironment, CreateGitService, CreateProject, CreateService, DiffQuery,
    Edit, EnvironmentAsks, EnvironmentId, EnvironmentName, EnvironmentRef, EnvironmentsQuery,
    OrganizationId, Permission, Principal, ProjectId, ProjectName, Publish, Published,
    ServiceLineageId, SetEnvironmentAsks, SettingPath, SyncChanges, SyncQuery, Trusted, Written,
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

fn acme(held: impl IntoIterator<Item = Permission>) -> Trusted {
    Trusted {
        repositories: vec![AuthorizedRepository {
            repository: backend::repo_name("acme/web"),
            repository_id: backend::repo_id(11),
            access: ServiceGitAccess::GithubInstallation { installation_id: 7 },
            default_branch: backend::git_branch("main"),
            branches: vec![backend::git_branch("dev")],
        }],
        permissions: Some(held.into_iter().collect::<BTreeSet<_>>()),
        ..Trusted::default()
    }
}

fn admin() -> Trusted {
    acme(Permission::ALL.iter().copied())
}

fn member() -> Trusted {
    acme(
        Permission::ALL
            .iter()
            .copied()
            .filter(|permission| *permission != Permission::EnvironmentsApprovals),
    )
}

fn carrying(approval: &str) -> Trusted {
    Trusted {
        approval: Approval::Approved(ApprovalDigest::parse(approval).unwrap()),
        ..admin()
    }
}

const UNRELATED: &str = "0:0000000000000000";

fn shop() -> (ConfigStore, Actor) {
    let store = backend::open();
    let system = Actor::system(OrganizationId::parse("org").unwrap());
    store
        .write(
            &system,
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
            &system,
            &CreateGitService {
                id: ServiceLineageId::parse(uuid(3)).unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                repository: backend::repo_name("acme/web"),
                branch: None,
            },
            &admin(),
        )
        .unwrap();
    store
        .write(&system, &ployz_store::Command::Publish(Publish::default()))
        .unwrap();
    store
        .write(
            &system,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(4)).unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    let person = Actor {
        principal: Some(Principal::parse("nick").unwrap()),
        ..system
    };
    (store, person)
}

fn asks(store: &ConfigStore, who: &Actor) -> Vec<(String, EnvironmentAsks)> {
    store
        .read(who, &EnvironmentsQuery::default())
        .unwrap()
        .environments
        .into_iter()
        .map(|listing| (listing.name.to_string(), listing.asks))
        .collect()
}

const FOLLOWS: EnvironmentAsks = EnvironmentAsks {
    agent_deploys: None,
    destructive_deploys: None,
};

#[test]
fn every_new_environment_follows_the_organizations_settings() {
    let (store, who) = shop();

    assert_eq!(
        asks(&store, &who),
        [
            ("production".to_owned(), FOLLOWS),
            ("staging".to_owned(), FOLLOWS),
        ]
    );
}

#[test]
fn only_a_caller_holding_environments_approvals_changes_what_asks_first() {
    let (store, who) = shop();
    let allow_agents = SetEnvironmentAsks {
        environment: at("production"),
        agent_deploys: Some(AskSetting::Allow),
        destructive_deploys: None,
    };

    let refused = store
        .write_trusted(&who, &allow_agents, &member())
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::from("forbidden"), "{refused:?}");
    assert_eq!(
        refused.message,
        "You can't change when agents ask first here."
    );
    assert_eq!(asks(&store, &who)[0].1, FOLLOWS);

    let Written::EnvironmentAsks(view) = store
        .write_trusted(
            &who,
            &ployz_store::Command::SetEnvironmentAsks(allow_agents),
            &admin(),
        )
        .unwrap()
    else {
        panic!("changing the settings answers EnvironmentAsks")
    };
    assert_eq!(view.environment, EnvironmentId::parse(uuid(2)).unwrap());
    let allowed = EnvironmentAsks {
        agent_deploys: Some(AskOrAllow::Allow),
        destructive_deploys: None,
    };
    assert_eq!(view.view.environments[0].asks, allowed);
    assert_eq!(
        asks(&store, &who),
        [
            ("production".to_owned(), allowed),
            ("staging".to_owned(), FOLLOWS),
        ]
    );
}

#[test]
fn an_environment_set_back_to_the_organization_follows_it_again() {
    let (store, who) = shop();
    let set = |agent_deploys, destructive_deploys| {
        store
            .write_trusted(
                &who,
                &SetEnvironmentAsks {
                    environment: at("production"),
                    agent_deploys,
                    destructive_deploys,
                },
                &admin(),
            )
            .unwrap();
    };
    set(Some(AskSetting::Allow), Some(AskSetting::Ask));
    assert_eq!(
        asks(&store, &who)[0].1,
        EnvironmentAsks {
            agent_deploys: Some(AskOrAllow::Allow),
            destructive_deploys: Some(AskOrAllow::Ask),
        }
    );

    set(Some(AskSetting::Organization), None);
    assert_eq!(
        asks(&store, &who)[0].1,
        EnvironmentAsks {
            agent_deploys: None,
            destructive_deploys: Some(AskOrAllow::Ask),
        }
    );
}

fn edit(store: &ConfigStore, who: &Actor, environment: &str, changes: &[(&str, Value)]) {
    let changes = changes
        .iter()
        .map(|(path, value)| Change::Set {
            path: SettingPath::parse(path).unwrap(),
            value: value.clone(),
        })
        .collect();
    let edit = Edit {
        environment: at(environment),
        expect: None,
        changes,
    };
    store.write_trusted(who, &edit, &admin()).unwrap();
}

fn sync_up(store: &ConfigStore, who: &Actor, trusted: &Trusted) -> Result<(), RpcError> {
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

fn production_flag(store: &ConfigStore, who: &Actor) -> Option<Value> {
    let query = ployz_store::EnvironmentQuery {
        environment: at("production"),
        path: Some(SettingPath::parse("web.env.FLAG").unwrap()),
        all: false,
    };
    let settings = store.read(who, &query).ok()?.settings;
    settings.into_iter().next().map(|setting| setting.value)
}

fn approval(refused: &RpcError) -> &str {
    assert_eq!(
        refused.code,
        RpcErrorCode::from("approval_required"),
        "{refused:?}"
    );
    refused.details["approval"].as_str().unwrap()
}

#[test]
fn a_yes_to_a_sync_covers_only_the_changes_it_reviewed() {
    let (store, who) = shop();
    store
        .write_trusted(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(5)).unwrap(),
                project: None,
                name: EnvironmentName::parse("fix-web").unwrap(),
                region: None,
                from: Some(EnvironmentName::parse("production").unwrap()),
            },
            &admin(),
        )
        .unwrap();
    edit(&store, &who, "fix-web", &[("web.env.FLAG", json!("on"))]);
    let before = store
        .read(
            &who,
            &DiffQuery {
                environment: at("production"),
            },
        )
        .unwrap()
        .version;

    let asked = sync_up(&store, &who, &carrying(UNRELATED)).unwrap_err();
    assert_eq!(asked.message, "A human must approve this sync first.");
    let first = approval(&asked).to_owned();
    assert!(first.starts_with(&format!("{before}:")), "{first}");
    assert!(production_flag(&store, &who).is_none());

    edit(&store, &who, "fix-web", &[("web.env.FLAG", json!("off"))]);
    let changed = sync_up(&store, &who, &carrying(&first)).unwrap_err();
    assert_ne!(approval(&changed), first);
    assert!(production_flag(&store, &who).is_none());

    sync_up(&store, &who, &carrying(approval(&changed))).unwrap();
    assert_eq!(production_flag(&store, &who), Some(json!("off")));
}

#[test]
fn a_yes_to_a_first_save_asks_again_once_its_draft_is_discarded() {
    let (store, who) = shop();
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
            &admin(),
        )
        .unwrap();
    let publish = |trusted: &Trusted| -> Result<Published, RpcError> {
        store.write_trusted(
            &who,
            &Publish {
                environment: at("staging"),
                ..Publish::default()
            },
            trusted,
        )
    };
    let asked = publish(&carrying(UNRELATED)).unwrap_err();
    let first = approval(&asked).to_owned();
    store
        .write_trusted(
            &who,
            &ployz_store::Discard {
                environment: at("staging"),
                target: None,
                path: None,
                version: None,
            },
            &admin(),
        )
        .unwrap();

    let stale = publish(&carrying(&first)).unwrap_err();
    assert_ne!(approval(&stale), first);
    let matching = publish(&carrying(approval(&stale))).unwrap();
    assert_eq!(matching.saved, None);
    assert_eq!(publish(&admin()).unwrap().saved, None);
}
