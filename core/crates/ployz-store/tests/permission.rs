//! Every command refuses a caller whose permissions, as Cloud found them, lack the one
//! it names, before it reads or writes anything. No permission set means no one
//! checked, which is only the hidden local Store and the Store's own automation: a
//! named caller with none sent holds none.

use std::collections::BTreeSet;

use ployz_core::{RpcError, ServiceName};
use ployz_store::{
    Actor, Admit, Cancel, CancelRemoval, Change, Command, ConfigStore, CreateEnvironment,
    CreateProject, CreateService, Deploy, DeploymentId, Edit, EnvironmentId, EnvironmentName,
    EnvironmentQuery, EnvironmentRef, OrganizationId, Permission, Principal, ProjectId,
    ProjectName, Removal, Remove, RemoveService, RenameProject, ServiceLineageId, SetBuildOrder,
    SetPrPlan, SettingPath, Trusted,
};
use serde_json::json;

use ployz_store::testing::backend;

fn shop() -> (ConfigStore, Actor) {
    let store = backend::open();
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000002")
                    .unwrap(),
                region: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000003").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    (store, who)
}

fn holding(permissions: &[Permission]) -> Trusted {
    Trusted {
        permissions: Some(permissions.iter().copied().collect::<BTreeSet<_>>()),
        ..Trusted::default()
    }
}

fn everything_but(missing: Permission) -> Trusted {
    holding(
        &Permission::ALL
            .iter()
            .copied()
            .filter(|p| *p != missing)
            .collect::<Vec<_>>(),
    )
}

fn set_replicas(count: u8) -> Edit {
    Edit {
        environment: EnvironmentRef::default(),
        expect: None,
        changes: vec![Change::Set {
            path: SettingPath::parse("web.replicas").unwrap(),
            value: json!(count),
        }],
    }
}

fn deploy_production(n: u8) -> Admit {
    Admit::Deploy(Deploy {
        id: DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap(),
        environment: EnvironmentRef {
            project: None,
            environment: Some(EnvironmentName::parse("production").unwrap()),
        },
        services: Vec::new(),
        version: None,
        upload_services: Vec::new(),
        upload: None,
        accept_volume_loss: Vec::new(),
        message: None,
        prune: false,
        no_prune: false,
        versions: Vec::new(),
        copies: Vec::new(),
        recreate: Vec::new(),
        rule: None,
        at: Default::default(),
        selected: Vec::new(),
    })
}

fn remove(environment: Option<&str>) -> Remove {
    Remove {
        project: ProjectName::parse("shop").unwrap(),
        environment: environment.map(|name| EnvironmentName::parse(name).unwrap()),
        version: None,
        accept_volume_loss: Default::default(),
        every_copy: Default::default(),
    }
}

/// Start removing the whole Project, deployed first so a Deployment takes it off;
/// that Deployment's id.
fn removing(store: &ConfigStore, who: &Actor) -> DeploymentId {
    backend::deploy(store, who, "production", 1);
    let mut remove = remove(None);
    let removal = match store.write(who, &remove) {
        Err(error) if error.code.as_str() == "confirmation_required" => {
            remove.version = error
                .details
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            store.write(who, &remove).unwrap()
        }
        other => other.unwrap(),
    };
    let Removal::Removing { left, .. } = removal else {
        panic!("the removal finished before anything could cancel it")
    };
    left.iter()
        .find_map(|left| left.deployment.as_ref().map(|d| d.id.clone()))
        .unwrap()
}

fn revision(store: &ConfigStore, who: &Actor) -> u64 {
    let query = EnvironmentQuery {
        environment: EnvironmentRef::default(),
        path: None,
        all: false,
    };
    store.read(who, &query).unwrap().environment.revision.0
}

fn needs(refused: &RpcError, permission: &str) {
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    let named: Permission = serde_json::from_value(json!(permission)).unwrap();
    assert_eq!(
        refused.message,
        format!("You can't {} here.", named.action())
    );
    assert_eq!(refused.details, json!({ "permission": permission }));
}

#[test]
fn a_write_without_the_permission_it_names_is_forbidden_and_writes_nothing() {
    let (store, who) = shop();
    let before = revision(&store, &who);
    let refused = store
        .write_trusted(
            &who,
            &set_replicas(2),
            &holding(&[Permission::ProjectRead, Permission::ChangesDeploy]),
        )
        .unwrap_err();
    needs(&refused, "changes:stage");
    assert_eq!(revision(&store, &who), before);
}

#[test]
fn a_named_caller_with_no_permission_set_holds_none() {
    let (store, system) = shop();
    let ada = Actor {
        organization: system.organization.clone(),
        principal: Some(Principal::parse("ada").unwrap()),
    };
    let before = revision(&store, &system);
    let refused = store
        .write_trusted(&ada, &set_replicas(2), &Trusted::default())
        .unwrap_err();
    needs(&refused, "changes:stage");
    let refused = store
        .commit(&ada, &Command::Edit(set_replicas(2)), &Trusted::default())
        .unwrap_err();
    needs(&refused, "changes:stage");
    assert_eq!(revision(&store, &system), before);
    store
        .write_trusted(
            &ada,
            &set_replicas(2),
            &holding(&[Permission::ChangesStage]),
        )
        .unwrap();
    assert_eq!(revision(&store, &system), before + 1);
}

#[test]
fn the_system_actor_with_no_permission_set_is_unchecked() {
    let (store, who) = shop();
    let before = revision(&store, &who);
    store
        .write_trusted(&who, &set_replicas(2), &Trusted::default())
        .unwrap();
    assert_eq!(revision(&store, &who), before + 1);
}

#[test]
fn a_deploy_without_changes_deploy_is_refused_before_it_looks_anything_up() {
    let (store, who) = shop();
    let nowhere = Admit::Deploy(Deploy {
        id: DeploymentId::parse("00000000-0000-4000-8000-000000000999").unwrap(),
        environment: EnvironmentRef {
            project: None,
            environment: Some(EnvironmentName::parse("nowhere").unwrap()),
        },
        services: Vec::new(),
        version: None,
        upload_services: Vec::new(),
        upload: None,
        accept_volume_loss: Vec::new(),
        message: None,
        prune: false,
        no_prune: false,
        versions: Vec::new(),
        copies: Vec::new(),
        recreate: Vec::new(),
        rule: None,
        at: Default::default(),
        selected: Vec::new(),
    });
    let refused = store
        .write_trusted(&who, &nowhere, &holding(&[Permission::ChangesStage]))
        .unwrap_err();
    needs(&refused, "changes:deploy");
    let missing = store
        .write_trusted(&who, &nowhere, &holding(&[Permission::ChangesDeploy]))
        .unwrap_err();
    assert_eq!(missing.code.as_str(), "not_found", "{missing:?}");
}

#[test]
fn a_replayed_deploy_is_refused_like_a_new_one() {
    let (store, who) = shop();
    backend::admit(&store, &who, "production", 1);
    let before = revision(&store, &who);
    let refused = store
        .write_trusted(
            &who,
            &deploy_production(1),
            &holding(&[Permission::ChangesStage]),
        )
        .unwrap_err();
    needs(&refused, "changes:deploy");
    assert_eq!(revision(&store, &who), before);
}

#[test]
fn deploying_a_staged_destroy_needs_changes_destroy() {
    let (store, who) = shop();
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    let before = revision(&store, &who);
    let mut keeping = deploy_production(2);
    if let Admit::Deploy(deploy) = &mut keeping {
        deploy.no_prune = true;
    }
    let refused = store
        .write_trusted(&who, &keeping, &holding(&[Permission::ChangesDeploy]))
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert_eq!(
        refused.message,
        "You can't destroy anything here, and this deploy would remove Service web. \
         Have a member, owner or admin deploy it."
    );
    assert_eq!(refused.details, json!({ "permission": "changes:destroy" }));
    assert_eq!(revision(&store, &who), before);
    store
        .write_trusted(
            &who,
            &deploy_production(2),
            &holding(&[Permission::ChangesDeploy, Permission::ChangesDestroy]),
        )
        .unwrap();
}

#[test]
fn the_build_order_a_project_rename_and_a_pr_plan_name_their_own_permissions() {
    let (store, who) = shop();
    let refused = store
        .write_trusted(
            &who,
            &SetPrPlan {
                project: None,
                repository: backend::repo_name("acme/web"),
                start_from: None,
                preview_rule: None,
                preview_cap: None,
            },
            &everything_but(Permission::ProjectEdit),
        )
        .unwrap_err();
    needs(&refused, "project:edit");
    let refused = store
        .write_trusted(
            &who,
            &SetBuildOrder { build_order: None },
            &everything_but(Permission::OrgSettings),
        )
        .unwrap_err();
    needs(&refused, "org:settings");
    let refused = store
        .write_trusted(
            &who,
            &RenameProject {
                project: ProjectName::parse("shop").unwrap(),
                name: ProjectName::parse("store").unwrap(),
            },
            &everything_but(Permission::ProjectEdit),
        )
        .unwrap_err();
    needs(&refused, "project:edit");
}

#[test]
fn removing_a_project_needs_project_delete_on_top_of_environment_delete() {
    let (store, who) = shop();
    let before = revision(&store, &who);
    let refused = store
        .write_trusted(
            &who,
            &remove(None),
            &holding(&[Permission::EnvironmentDelete]),
        )
        .unwrap_err();
    needs(&refused, "project:delete");
    let refused = store
        .write_trusted(
            &who,
            &remove(Some("production")),
            &holding(&[Permission::ProjectDelete]),
        )
        .unwrap_err();
    needs(&refused, "environment:delete");
    assert_eq!(revision(&store, &who), before);
}

/// Stopping a removal is stopping its Deployment, so both routes to it answer a
/// caller the same way: changes:deploy is enough, and nothing less is.
#[test]
fn cancelling_a_removal_needs_changes_deploy_on_either_route() {
    let cancel = CancelRemoval {
        project: ProjectName::parse("shop").unwrap(),
        environment: None,
    };

    let (store, who) = shop();
    let deployment = removing(&store, &who);
    let refused = store
        .write_trusted(&who, &cancel, &everything_but(Permission::ChangesDeploy))
        .unwrap_err();
    needs(&refused, "changes:deploy");
    let refused = store
        .write_trusted(
            &who,
            &Cancel { deployment },
            &everything_but(Permission::ChangesDeploy),
        )
        .unwrap_err();
    needs(&refused, "changes:deploy");
    let cancelled = store
        .write_trusted(&who, &cancel, &holding(&[Permission::ChangesDeploy]))
        .unwrap();
    assert_eq!(cancelled.cancelled.len(), 1);

    let (store, who) = shop();
    let deployment = removing(&store, &who);
    store
        .write_trusted(
            &who,
            &Cancel { deployment },
            &holding(&[Permission::ChangesDeploy]),
        )
        .unwrap();
    let over = store
        .write_trusted(&who, &cancel, &holding(&[Permission::ChangesDeploy]))
        .unwrap_err();
    assert!(
        over.message.contains("isn't being removed"),
        "cancelling the Deployment should have ended the removal: {over:?}"
    );
}

fn staging() -> EnvironmentRef {
    EnvironmentRef {
        project: None,
        environment: Some(EnvironmentName::parse("staging").unwrap()),
    }
}

const PRODUCTION: &str = "00000000-0000-4000-8000-000000000002";
const STAGING: &str = "00000000-0000-4000-8000-000000000004";

fn deploying_to(environment: &str) -> Trusted {
    Trusted {
        environment: Some(EnvironmentId::parse(environment).unwrap()),
        ..holding(&[Permission::ChangesStage, Permission::ChangesDeploy])
    }
}

fn with_staging() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(STAGING).unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    (store, who)
}

#[test]
fn a_token_for_one_environment_writes_it_and_is_refused_elsewhere_writing_nothing() {
    let (store, who) = with_staging();
    store
        .write_trusted(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: staging(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
            &deploying_to(STAGING),
        )
        .unwrap();
    let before = revision(&store, &who);
    let refused = store
        .write_trusted(&who, &set_replicas(2), &deploying_to(STAGING))
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    assert_eq!(
        refused.message,
        "This token can deploy only to the Environment it was made for."
    );
    assert_eq!(refused.details, json!({ "environment": STAGING }));
    assert_eq!(revision(&store, &who), before);
    let refused = store
        .write_trusted(&who, &deploy_production(1), &deploying_to(STAGING))
        .unwrap_err();
    assert_eq!(
        refused.message,
        "This token can deploy only to the Environment it was made for."
    );
    assert_eq!(revision(&store, &who), before);
    store
        .write_trusted(&who, &set_replicas(2), &deploying_to(PRODUCTION))
        .unwrap();
    assert_eq!(revision(&store, &who), before + 1);
}

#[test]
fn a_token_for_one_projects_production_writes_no_other_projects_production() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000020").unwrap(),
                name: ProjectName::parse("blog").unwrap(),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000021")
                    .unwrap(),
                region: None,
            },
        )
        .unwrap();
    let blog = EnvironmentRef {
        project: Some(ProjectName::parse("blog").unwrap()),
        environment: Some(EnvironmentName::parse("production").unwrap()),
    };
    let create = CreateService {
        id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000022").unwrap(),
        environment: blog.clone(),
        name: ServiceName::parse("web").unwrap(),
        image: Some("nginx:1".into()),
        template: None,
    };
    let refused = store
        .write_trusted(&who, &create, &deploying_to(PRODUCTION))
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");
    let Admit::Deploy(deploy) = deploy_production(1) else {
        unreachable!()
    };
    let deploy = Admit::Deploy(Deploy {
        environment: blog,
        ..deploy
    });
    let refused = store
        .write_trusted(&who, &deploy, &deploying_to(PRODUCTION))
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "forbidden", "{refused:?}");

    store
        .write_trusted(
            &who,
            &create,
            &deploying_to("00000000-0000-4000-8000-000000000021"),
        )
        .unwrap();
}

/// `command`, sent as Cloud sends it, by a token holding every permission but
/// limited to the Environment `environment`.
fn send(
    store: &ConfigStore,
    who: &Actor,
    command: serde_json::Value,
    environment: &str,
) -> Result<ployz_store::Written, RpcError> {
    let command = Command::decode(command).unwrap();
    store.write_trusted(
        who,
        &command,
        &Trusted {
            environment: Some(EnvironmentId::parse(environment).unwrap()),
            ..holding(Permission::ALL)
        },
    )
}

fn outside_staging(refused: Result<ployz_store::Written, RpcError>, command: &str) {
    let refused = refused.expect_err(command);
    assert_eq!(refused.code.as_str(), "forbidden", "{command}: {refused:?}");
    assert_eq!(
        refused.message, "This token can deploy only to the Environment it was made for.",
        "{command}"
    );
}

#[test]
fn a_token_for_one_environment_writes_no_other_through_any_command() {
    let (store, who) = with_staging();
    let production = json!({ "environment": "production" });
    let at = |mut command: serde_json::Value| {
        command
            .as_object_mut()
            .unwrap()
            .insert("environment".into(), production.clone());
        command
    };
    // Each lands, in order, for a token made for production (qa for the one creating it).
    const QA: &str = "00000000-0000-4000-8000-000000000015";
    let writes = [
        at(
            json!({ "command": "create_service", "id": "00000000-0000-4000-8000-000000000010", "name": "api", "image": "nginx:1" }),
        ),
        at(json!({ "command": "rename_service", "service": "api", "name": "api2" })),
        at(json!({ "command": "remove_service", "service": "api2" })),
        at(
            json!({ "command": "create_volume", "id": "00000000-0000-4000-8000-000000000011", "name": "data" }),
        ),
        at(
            json!({ "command": "set_volume_shared_writes", "volume": "data", "shared_writes": false }),
        ),
        at(json!({ "command": "rename_volume", "volume": "data", "name": "data2" })),
        at(json!({ "command": "remove_volume", "volume": "data2" })),
        at(
            json!({ "command": "create_config", "id": "00000000-0000-4000-8000-000000000012", "name": "conf" }),
        ),
        at(
            json!({ "command": "put_config_file", "config": "conf", "file": "a.txt", "content": "a" }),
        ),
        at(
            json!({ "command": "attach_config", "service": "web", "config": "conf", "dir": "/etc/conf" }),
        ),
        at(json!({ "command": "detach_config", "service": "web", "config": "conf" })),
        at(json!({ "command": "remove_config_file", "config": "conf", "file": "a.txt" })),
        at(json!({ "command": "rename_config", "config": "conf", "name": "conf2" })),
        at(json!({ "command": "delete_config", "config": "conf2" })),
        at(
            json!({ "command": "edit", "changes": [{ "op": "set", "path": "web.replicas", "value": 2 }] }),
        ),
        at(json!({ "command": "add_domain", "service": "web", "hostname": "web.example.com" })),
        at(json!({ "command": "remove_domain", "domain": "web.example.com" })),
        at(json!({ "command": "discard" })),
        at(json!({ "command": "batch", "commands": [
            { "command": "create_service", "id": "00000000-0000-4000-8000-000000000013", "name": "worker", "image": "nginx:1" },
        ] })),
        at(json!({ "command": "publish", "id": "00000000-0000-4000-8000-000000000014" })),
        at(json!({ "command": "set_environment_asks", "agent_deploys": "allow" })),
        json!({ "command": "create_environment", "id": QA, "name": "qa" }),
    ];
    for command in writes {
        let name = command.get("command").unwrap().to_string();
        let own = if name == "\"create_environment\"" {
            QA
        } else {
            PRODUCTION
        };
        outside_staging(send(&store, &who, command.clone(), STAGING), &name);
        send(&store, &who, command, own).unwrap_or_else(|error| panic!("{name}: {error:?}"));
    }

    let deploy = serde_json::to_value(Command::Admit(deploy_production(1))).unwrap();
    outside_staging(send(&store, &who, deploy.clone(), STAGING), "admit");
    let Ok(ployz_store::Written::Deployment(deployment)) = send(&store, &who, deploy, PRODUCTION)
    else {
        panic!("a Deploy answers its Deployment");
    };
    for command in ["start", "cancel"] {
        let sent = json!({ "command": command, "deployment": deployment.id });
        outside_staging(send(&store, &who, sent, STAGING), command);
    }

    // What names no Environment is refused to every token limited to some.
    let unnamed = [
        json!({ "command": "rename_project", "project": "shop", "name": "store" }),
        json!({ "command": "set_build_order", "build_order": null }),
        json!({ "command": "create_environment", "id": "00000000-0000-4000-8000-000000000016", "name": "fix", "from": "production" }),
        json!({ "command": "set_default_environment", "environment": { "environment": "staging" } }),
    ];
    for command in unnamed {
        let name = command.get("command").unwrap().to_string();
        outside_staging(send(&store, &who, command.clone(), STAGING), &name);
        let refused = send(&store, &who, command, PRODUCTION).expect_err(&name);
        assert_eq!(refused.code.as_str(), "forbidden", "{name}: {refused:?}");
    }
}

#[test]
fn restoring_a_backup_needs_servers_operate() {
    let (store, who) = shop();
    let before = revision(&store, &who);
    let restore: ployz_store::RestoreBackup = serde_json::from_value(json!({
        "id": "00000000-0000-4000-8000-000000000009",
        "name": "pgdata-restored",
        "origin": "a".repeat(64),
        "manifest": "b".repeat(64),
        "bound": 5_000_000_000_u64,
        "at": 1_765_000_000_000_u64,
        "made_at": 1_765_000_100_000_u64,
        "nonce": "c".repeat(32),
    }))
    .unwrap();
    let refused = store
        .write_trusted(&who, &restore, &everything_but(Permission::ServersOperate))
        .unwrap_err();
    needs(&refused, "servers:operate");
    let created: ployz_store::CreateVolume = serde_json::from_value(json!({
        "id": "00000000-0000-4000-8000-000000000010",
        "name": "pgdata-created",
        "restored_from": { "volume": "a".repeat(64), "at": 1_765_000_000_u64, "backup": "b".repeat(64) },
    }))
    .unwrap();
    let refused = store
        .write_trusted(&who, &created, &everything_but(Permission::ServersOperate))
        .unwrap_err();
    needs(&refused, "servers:operate");
    assert_eq!(revision(&store, &who), before);
}
