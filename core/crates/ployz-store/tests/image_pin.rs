#![expect(
    clippy::indexing_slicing,
    reason = "Fixed results use indexing; missing entries must fail the test."
)]

use std::collections::BTreeMap;

use ployz_core::{ImageDigest, ServiceName};
use ployz_store::{
    Actor, Admit, Claimed, ConfigStore, CreateProject, CreateService, Deploy, DeploymentId,
    DiffQuery, EnvironmentId, EnvironmentRef, Latest, OrganizationId, PlanQuery, ProjectId,
    ProjectName, RenameService, Retry, RunEvidence, RunnerId, ServiceLineageId, SettingPath,
    SourcesQuery,
};
use ployz_store::{Change, Command, Edit};

use ployz_store::testing::backend;
use ployz_store::testing::shop::{registry_worker, set};
use serde_json::json;

const TAG: &str = "ghcr.io/acme/web:1";

fn who() -> Actor {
    Actor::system(OrganizationId::parse("org").unwrap())
}

fn web() -> ServiceName {
    ServiceName::parse("web").unwrap()
}

fn digest(hex: char) -> String {
    format!("sha256:{}", hex.to_string().repeat(64))
}

fn shop(store: &ConfigStore) {
    store
        .write(
            &who(),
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
            &who(),
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000003").unwrap(),
                environment: EnvironmentRef::default(),
                name: web(),
                image: Some(TAG.into()),
                template: None,
            },
        )
        .unwrap();
}

fn deploy(store: &ConfigStore, n: u8) -> DeploymentId {
    let id = DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap();
    store
        .write_trusted(
            &who(),
            &Admit::Deploy(Deploy {
                id: id.clone(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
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
            &ployz_store::Trusted::default(),
        )
        .unwrap();
    id
}

fn pick(store: &ConfigStore, n: u8, service: ServiceName, digest: &ImageDigest) -> DeploymentId {
    let id = DeploymentId::parse(format!("00000000-0000-4000-8000-0000000002{n:02}")).unwrap();
    store
        .write_trusted(
            &who(),
            &Admit::Latest(Latest {
                id: id.clone(),
                environment: EnvironmentRef::default(),
                services: vec![service.clone()],
                message: None,
                at: BTreeMap::from([(service, digest.clone())]),
            }),
            &ployz_store::Trusted::default(),
        )
        .unwrap();
    id
}

fn runner(name: &str) -> RunnerId {
    RunnerId::parse(name).unwrap()
}

fn worker() -> ServiceName {
    ServiceName::parse("worker").unwrap()
}

fn runs(claimed: &Claimed) -> Option<String> {
    runs_of(claimed, &web())
}

fn runs_of(claimed: &Claimed, service: &ServiceName) -> Option<String> {
    claimed
        .ran
        .get(service)?
        .ran
        .pin
        .as_ref()
        .map(|pin| pin.image.clone())
}

fn pinned_first(store: &ConfigStore) -> (DeploymentId, String) {
    shop(store);
    let first = deploy(store, 1);
    let claimed = store.claim(&first, &runner("a")).unwrap();
    assert_eq!(claimed.tags, BTreeMap::from([(web(), TAG.to_owned())]));
    assert_eq!(runs(&claimed), None);
    let pinned = format!("{TAG}@{}", digest('a'));
    let ran = store
        .pin_tags(
            &first,
            &runner("a"),
            &BTreeMap::from([(web(), pinned.clone())]),
        )
        .unwrap();
    assert_eq!(ran[&web()].pin.as_ref().unwrap().image, pinned);
    (first, pinned)
}

#[test]
fn a_reclaim_runs_the_first_pin_even_when_the_tag_moved() {
    let store = backend::open();
    let (first, pinned) = pinned_first(&store);
    let again = store.claim(&first, &runner("a")).unwrap();
    assert!(again.tags.is_empty());
    assert_eq!(runs(&again).as_deref(), Some(pinned.as_str()));
    let moved = format!("{TAG}@{}", digest('b'));
    let ran = store
        .pin_tags(&first, &runner("a"), &BTreeMap::from([(web(), moved)]))
        .unwrap();
    assert_eq!(ran[&web()].pin.as_ref().unwrap().image, pinned);
}

#[test]
fn a_pin_of_another_tag_is_refused() {
    let store = backend::open();
    let (first, _) = pinned_first(&store);
    let other = format!("ghcr.io/acme/web:2@{}", digest('c'));
    assert!(
        store
            .pin_tags(&first, &runner("a"), &BTreeMap::from([(web(), other)]))
            .is_err()
    );
}

#[test]
fn a_retry_runs_the_pin_of_the_deployment_it_retries() {
    let store = backend::open();
    let (first, pinned) = pinned_first(&store);
    store
        .record(&first, &runner("a"), RunEvidence::Abandoned)
        .unwrap();
    let retry = DeploymentId::parse("00000000-0000-4000-8000-000000000199").unwrap();
    store
        .write_trusted(
            &who(),
            &Admit::Retry(Retry {
                id: retry.clone(),
                deployment: first,
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &ployz_store::Trusted::default(),
        )
        .unwrap();
    let retried = store.claim(&retry, &runner("b")).unwrap();
    assert!(retried.tags.is_empty());
    assert_eq!(runs(&retried).as_deref(), Some(pinned.as_str()));
}

#[test]
fn a_new_deploy_pins_the_tag_again() {
    let store = backend::open();
    let (first, _) = pinned_first(&store);
    store
        .record(&first, &runner("a"), RunEvidence::Abandoned)
        .unwrap();
    let next = deploy(&store, 2);
    let claimed = store.claim(&next, &runner("c")).unwrap();
    assert_eq!(claimed.tags, BTreeMap::from([(web(), TAG.to_owned())]));
}

#[test]
fn a_picked_digest_runs_saved_state_and_leaves_staged_changes_staged() {
    let store = backend::open();
    shop(&store);
    registry_worker(&store, &who());
    set(&store, &who(), "worker.replicas", json!(3));
    let picked = ImageDigest::parse(digest('d')).unwrap();
    let id = pick(&store, 1, worker(), &picked);
    let claimed = store.claim(&id, &runner("b")).unwrap();
    assert!(claimed.tags.is_empty());
    assert_eq!(
        runs_of(&claimed, &worker()),
        Some(format!("ghcr.io/acme/worker@{picked}"))
    );
    let staged = store
        .read(
            &who(),
            &DiffQuery {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap();
    assert!(staged.total_count > 0);
}

#[test]
fn a_pick_of_an_image_no_rule_covers_is_refused() {
    let store = backend::open();
    shop(&store);
    let first = deploy(&store, 1);
    store.claim(&first, &runner("a")).unwrap();
    store
        .record(&first, &runner("a"), RunEvidence::Abandoned)
        .unwrap();
    let refused = store
        .write_trusted(
            &who(),
            &Admit::Latest(Latest {
                id: DeploymentId::parse("00000000-0000-4000-8000-000000000201").unwrap(),
                environment: EnvironmentRef::default(),
                services: vec![web()],
                message: None,
                at: BTreeMap::from([(web(), ImageDigest::parse(digest('d')).unwrap())]),
            }),
            &ployz_store::Trusted::default(),
        )
        .unwrap_err();
    assert_eq!(
        refused.details.get("service"),
        Some(&json!("web")),
        "{refused:?}"
    );
}

#[test]
fn a_tag_that_moved_since_it_was_pinned_reads_as_a_new_image() {
    let store = backend::open();
    shop(&store);
    let id = deploy(&store, 1);
    store.claim(&id, &runner("a")).unwrap();
    let pinned = format!("{TAG}@{}", digest('a'));
    store
        .pin_tags(&id, &runner("a"), &BTreeMap::from([(web(), pinned)]))
        .unwrap();
    let organization = OrganizationId::parse("org").unwrap();
    let images = store.read(&who(), &SourcesQuery::default()).unwrap();
    let latest = images.images[0].latest.clone().unwrap();
    assert_eq!(latest.digest, digest('a'));
    assert!(!images.images[0].stale);
    store
        .observe_images(
            &organization,
            &BTreeMap::from([(TAG.to_owned(), digest('b'))]),
        )
        .unwrap();
    let images = store.read(&who(), &SourcesQuery::default()).unwrap();
    assert_eq!(
        images.images[0].latest.as_ref().unwrap().digest,
        digest('b')
    );
}

#[test]
fn a_renamed_service_runs_the_digest_picked_by_its_new_name() {
    let store = backend::open();
    shop(&store);
    registry_worker(&store, &who());
    let jobs = ServiceName::parse("jobs").unwrap();
    store
        .write(
            &who(),
            &RenameService {
                environment: EnvironmentRef::default(),
                service: worker(),
                name: jobs.clone(),
            },
        )
        .unwrap();
    let first = deploy(&store, 1);
    store.claim(&first, &runner("a")).unwrap();
    store
        .record(&first, &runner("a"), RunEvidence::Abandoned)
        .unwrap();
    let picked = ImageDigest::parse(digest('e')).unwrap();
    let id = pick(&store, 1, jobs, &picked);
    let claimed = store.claim(&id, &runner("b")).unwrap();
    assert!(claimed.tags.is_empty());
    assert_eq!(
        runs_of(&claimed, &worker()),
        Some(format!("ghcr.io/acme/worker@{picked}"))
    );
}

fn plan(store: &ConfigStore) -> ployz_store::PlanView {
    store
        .read(
            &who(),
            &PlanQuery {
                target: true,
                ..PlanQuery::default()
            },
        )
        .unwrap()
}

fn staged_paths(store: &ConfigStore) -> Vec<String> {
    store
        .read(
            &who(),
            &DiffQuery {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap()
        .changes
        .into_iter()
        .flat_map(|node| node.settings)
        .map(|setting| setting.path)
        .collect()
}

fn try_set(store: &ConfigStore, path: &str, value: serde_json::Value) -> bool {
    store
        .write(
            &who(),
            &Command::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse(path).unwrap(),
                    value,
                }],
            }),
        )
        .is_ok()
}

#[test]
fn a_staged_update_is_a_change_the_next_deploy_runs_as_its_digest() {
    let store = backend::open();
    shop(&store);
    set(&store, &who(), "web.update", json!(digest('d')));
    assert!(staged_paths(&store).contains(&"web.update".to_owned()));
    let runs = format!("ghcr.io/acme/web@{}", digest('d'));
    let planned = plan(&store);
    assert_eq!(planned.pins[&web()].tag, TAG);
    assert_eq!(planned.pins[&web()].image, runs);
    let id = deploy(&store, 1);
    let claimed = store.claim(&id, &runner("a")).unwrap();
    assert!(claimed.tags.is_empty());
    assert_eq!(runs_of(&claimed, &web()), Some(runs));
}

#[test]
fn an_update_picked_over_another_running_digest_is_ignored() {
    let store = backend::open();
    shop(&store);
    set(
        &store,
        &who(),
        "web.update",
        json!({ "to": digest('d'), "from": digest('c') }),
    );
    assert!(plan(&store).pins.is_empty());
    let id = deploy(&store, 1);
    let claimed = store.claim(&id, &runner("a")).unwrap();
    assert_eq!(claimed.tags, BTreeMap::from([(web(), TAG.to_owned())]));
}

#[test]
fn an_update_that_is_not_a_digest_of_the_image_is_refused() {
    let store = backend::open();
    shop(&store);
    assert!(!try_set(&store, "web.update", json!("a".repeat(40))));
    assert!(!try_set(
        &store,
        "web.update",
        json!({ "to": digest('d'), "extra": 1 })
    ));
    assert!(try_set(&store, "web.update", json!(digest('d'))));
}

#[test]
fn another_image_drops_the_update() {
    let store = backend::open();
    shop(&store);
    set(&store, &who(), "web.update", json!(digest('d')));
    set(&store, &who(), "web.image", json!("ghcr.io/acme/web:2"));
    assert!(!staged_paths(&store).contains(&"web.update".to_owned()));
    assert!(plan(&store).pins.is_empty());
}

#[test]
fn auto_update_runs_the_tag_and_not_the_update() {
    let store = backend::open();
    shop(&store);
    set(&store, &who(), "web.update", json!(digest('d')));
    set(&store, &who(), "web.autoDeploy", json!(true));
    assert!(plan(&store).pins.is_empty());
    let id = deploy(&store, 1);
    let claimed = store.claim(&id, &runner("a")).unwrap();
    assert_eq!(claimed.tags, BTreeMap::from([(web(), TAG.to_owned())]));
}
