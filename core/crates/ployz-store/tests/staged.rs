use ployz_core::ServiceName;
use ployz_core::config::ReviewLifecycleKind;
use ployz_core::config::VolumeKind;
use ployz_store::testing::backend;
use ployz_store::{
    Actor, Admit, AgentVia, Change, ConfigStore, CreateProject, CreateService, Deploy,
    DeploymentId, DeploymentSummary, DiffQuery, Discard, DiscardTarget, Edit, EnvironmentId,
    EnvironmentRef, OrganizationId, Principal, ProjectId, ProjectName, ServiceLineageId,
    SettingPath, Staged, StagedBy, StagingAgent, Trusted,
};
use ployz_store::{CreateVolume, Mount, RemoveVolume, VolumeId, VolumeName};
use serde_json::{Value, json};

const ENVIRONMENT: &str = "00000000-0000-4000-8000-000000000002";

struct Writer {
    who: Actor,
    trusted: Trusted,
}

fn ada(agent: bool) -> Writer {
    Writer {
        who: Actor {
            organization: OrganizationId::parse("org").unwrap(),
            principal: Some(Principal::parse("Ada Lovelace").unwrap()),
        },
        trusted: Trusted {
            user: Some("u-ada".into()),
            permissions: Some(ployz_store::Permission::ALL.iter().copied().collect()),
            agent: agent.then(|| StagingAgent {
                client: "Claude Code".into(),
                via: AgentVia::RemoteMcp,
            }),
            ..Trusted::default()
        },
    }
}

fn system() -> Writer {
    Writer {
        who: Actor::system(OrganizationId::parse("org").unwrap()),
        trusted: Trusted::default(),
    }
}

fn by(agent: bool) -> StagedBy {
    let writer = ada(agent);
    StagedBy {
        user: "u-ada".into(),
        name: writer.who.principal.unwrap(),
        agent: writer.trusted.agent,
    }
}

fn shop() -> ConfigStore {
    let store = backend::open();
    let who = system().who;
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse(ENVIRONMENT).unwrap(),
                region: None,
            },
        )
        .unwrap();
    for (n, name) in [(3, "web"), (4, "api")] {
        create(&store, &system(), n, name);
    }
    deploy(&store, &system(), 1);
    store
}

fn create(store: &ConfigStore, writer: &Writer, n: u8, name: &str) {
    store
        .write_trusted(
            &writer.who,
            &CreateService {
                id: ServiceLineageId::parse(format!("00000000-0000-4000-8000-0000000000{n:02}"))
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse(name).unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
            &writer.trusted,
        )
        .unwrap();
}

fn set(store: &ConfigStore, writer: &Writer, path: &str, value: Value) {
    store
        .write_trusted(
            &writer.who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse(path).unwrap(),
                    value,
                }],
            },
            &writer.trusted,
        )
        .unwrap();
}

fn deploy(store: &ConfigStore, writer: &Writer, n: u8) -> DeploymentSummary {
    let id = DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap();
    let summary = store
        .write_trusted(
            &writer.who,
            &Admit::Deploy(Deploy {
                id: id.clone(),
                environment: EnvironmentRef::default(),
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
            }),
            &writer.trusted,
        )
        .unwrap();
    backend::run(store, &id);
    summary
}

fn staged(store: &ConfigStore) -> Vec<(String, Option<StagedBy>)> {
    let view = store.read(&system().who, &DiffQuery::default()).unwrap();
    let mut rows: Vec<(String, Option<StagedBy>)> = view
        .review_changes()
        .iter()
        .flat_map(|change| {
            let paths: Vec<String> = match change.lifecycle != ReviewLifecycleKind::Update {
                true => vec![change.path()],
                false => change.settings.iter().map(|row| row.path.clone()).collect(),
            };
            paths
        })
        .map(|path| {
            let by = view
                .staged_by
                .iter()
                .find(|row| row.path.as_deref() == Some(path.as_str()))
                .map(|row| row.by.clone());
            (path, by)
        })
        .collect();
    rows.sort();
    rows
}

fn unlisted(store: &ConfigStore) -> Vec<Staged> {
    let view = store.read(&system().who, &DiffQuery::default()).unwrap();
    view.staged_by
        .into_iter()
        .filter(|row| row.path.is_none())
        .collect()
}

#[test]
fn each_change_is_staged_by_whoever_last_wrote_it() {
    let store = shop();
    set(&store, &ada(true), "web.replicas", json!(3));
    set(&store, &ada(true), "api.replicas", json!(2));
    set(&store, &ada(false), "api.replicas", json!(4));
    assert_eq!(
        staged(&store),
        vec![
            ("api.replicas".into(), Some(by(false))),
            ("web.replicas".into(), Some(by(true))),
        ]
    );
    set(&store, &system(), "api.replicas", json!(5));
    assert_eq!(
        staged(&store),
        vec![
            ("api.replicas".into(), None),
            ("web.replicas".into(), Some(by(true))),
        ]
    );
    let shipped = deploy(&store, &ada(false), 2);
    assert_eq!(shipped.staged_by, vec![by(true)]);
    assert_eq!(staged(&store), Vec::new());
    assert_eq!(
        unlisted(&store)
            .into_iter()
            .map(|row| row.by)
            .collect::<Vec<_>>(),
        vec![by(true)],
        "the agent's row stays recorded as it shipped, so its ask reads deployed"
    );
}

#[test]
fn an_edit_to_a_new_service_makes_it_the_editor_s() {
    let store = shop();
    create(&store, &ada(true), 5, "cache");
    assert_eq!(staged(&store), vec![("cache".into(), Some(by(true)))]);
    set(&store, &ada(false), "cache.replicas", json!(2));
    assert_eq!(staged(&store), vec![("cache".into(), Some(by(false)))]);
}

#[test]
fn a_discard_of_one_author_s_paths_keeps_everyone_else_s() {
    let store = shop();
    set(&store, &ada(true), "web.replicas", json!(3));
    create(&store, &ada(true), 5, "cache");
    set(&store, &ada(true), "cache.replicas", json!(2));
    set(&store, &ada(false), "api.replicas", json!(4));
    let agent: Vec<Staged> = store
        .read(&system().who, &DiffQuery::default())
        .unwrap()
        .staged_by
        .into_iter()
        .filter(|row| row.by == by(true) && row.path.is_some())
        .collect();
    assert_eq!(agent.len(), 2, "{agent:?}");
    let writer = ada(false);
    store
        .write_trusted(
            &writer.who,
            &Discard {
                environment: EnvironmentRef::default(),
                target: Some(DiscardTarget::Head),
                path: None,
                paths: ["web.replicas", "cache", "cache.replicas"]
                    .into_iter()
                    .map(|path| SettingPath::parse(path).unwrap())
                    .collect(),
                version: None,
            },
            &writer.trusted,
        )
        .unwrap();
    assert_eq!(
        staged(&store),
        vec![("api.replicas".into(), Some(by(false)))]
    );
    let now = unlisted(&store);
    for row in &agent {
        assert_eq!(
            now.iter().find(|now| now.key == row.key).map(|now| &now.by),
            Some(&by(false)),
            "a discard is the discarder's write, so the agent's ask reads discarded by them"
        );
    }
}

fn discard_paths(store: &ConfigStore, paths: &[&str]) {
    let writer = ada(false);
    store
        .write_trusted(
            &writer.who,
            &Discard {
                environment: EnvironmentRef::default(),
                target: Some(DiscardTarget::Head),
                path: None,
                paths: paths
                    .iter()
                    .map(|path| SettingPath::parse(path).unwrap())
                    .collect(),
                version: None,
            },
            &writer.trusted,
        )
        .unwrap();
}

fn add_volume(store: &ConfigStore, writer: &Writer) {
    store
        .write_trusted(
            &writer.who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: VolumeKind::Docker {},
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("data").unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
            &writer.trusted,
        )
        .unwrap();
}

#[test]
fn a_removed_volume_and_its_mount_discard_together_in_either_order() {
    for paths in [
        ["volumes.data", "web.mounts.data"],
        ["web.mounts.data", "volumes.data"],
    ] {
        let store = shop();
        add_volume(&store, &system());
        deploy(&store, &system(), 2);
        let writer = ada(true);
        store
            .write_trusted(
                &writer.who,
                &RemoveVolume {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse("data").unwrap(),
                },
                &writer.trusted,
            )
            .unwrap();
        discard_paths(&store, &paths);
        assert_eq!(staged(&store), Vec::new(), "{paths:?}");
    }
}
