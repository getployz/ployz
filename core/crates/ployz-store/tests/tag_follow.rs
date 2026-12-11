use ployz_core::ServiceName;
use ployz_store::testing::backend;
use ployz_store::testing::shop::*;
use ployz_store::{EnvironmentRef, SystemEvent, TagObserved, TagPin, Trusted};
use serde_json::json;

const TAG: &str = "docker.io/acme/hello:latest";
const OTHER: &str = "docker.io/acme/bye:latest";

fn image(digest: char) -> String {
    format!("{TAG}@sha256:{}", digest.to_string().repeat(64))
}

fn observed(image: Option<String>) -> SystemEvent {
    SystemEvent::TagObserved(TagObserved {
        tag: TAG.to_owned(),
        image,
    })
}

fn at(secs: i64) -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    i64::try_from(now.as_secs()).unwrap() + secs
}

fn hello(on: bool) -> (ployz_store::ConfigStore, ployz_store::Actor) {
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000007")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("db").unwrap(),
                image: Some(format!(
                    "docker.io/library/postgres@sha256:{}",
                    "c".repeat(64)
                )),
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000006")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("hello").unwrap(),
                image: Some(TAG.to_owned()),
                template: None,
            },
        )
        .unwrap();
    set(&store, &who, "hello.autoDeploy", json!(on));
    publish(&store, &who);
    approve_follow(&store, &who, (5, 1), ("hello", "acme/hello"));
    deploy_all(&store, "00000000-0000-4000-8000-000000000101");
    (store, who)
}

/// Save a registry rule, generation `generation` of rule `id`, that approves Service
/// `name` on `repository` with its settings as they are Saved, so its tag's moves deploy.
fn approve_follow(
    store: &ployz_store::ConfigStore,
    who: &ployz_store::Actor,
    (id, generation): (u8, u64),
    (name, repository): (&str, &str),
) {
    use ployz_core::authority::rule::{RegistrySource, RuleService, RuleSource, template};
    use ployz_core::authority::{AutoDeployRule, RuleId, Signed, Signer, SignerKey, Timestamp};
    let read = |staged| -> ployz_store::RuleView {
        store
            .read(
                who,
                &ployz_store::RuleQuery {
                    environment: EnvironmentRef::default(),
                    staged,
                },
            )
            .unwrap()
    };
    let view = read(false);
    let spec = (view.target.iter())
        .find(|spec| spec.name.as_str() == name)
        .unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let rule = AutoDeployRule {
        proposal: None,
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        rule: RuleId::from_bytes([id; 16]),
        generation,
        namespace: view.namespace.clone(),
        machines: Vec::new(),
        source: RuleSource::Registry(RegistrySource {
            host: "docker.io".into(),
            repository: repository.into(),
        }),
        services: vec![RuleService {
            name: spec.name.clone(),
            template: template(spec, &view.namespace).unwrap(),
            policy: None,
            secrets: None,
            seeded: None,
            image_from: None,
        }],
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended: false,
        preview: None,
        signer: SignerKey::Device(ployz_core::DeviceKey::from_bytes(
            *signer.public().as_bytes(),
        )),
    };
    store
        .write_trusted(
            who,
            &ployz_store::Command::Publish(ployz_store::Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: read(true).version,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: Some(ployz_store::SavedRule {
                    rule: Box::new(Signed::sign(&rule, &signer).unwrap()),
                    births: Default::default(),
                    prior: (generation > 1).then(|| ployz_store::RulePrior {
                        rule: RuleId::from_bytes([id; 16]),
                        generation: generation - 1,
                    }),
                    withdrawals: Vec::new(),
                }),
            }),
            &Trusted::default(),
        )
        .unwrap();
}

fn deploy_all(store: &ployz_store::ConfigStore, id: &str) {
    let who = ployz_store::Actor::system(org());
    let id = ployz_store::DeploymentId::parse(id).unwrap();
    store
        .write_trusted(
            &who,
            &ployz_store::Admit::Deploy(ployz_store::Deploy {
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
            &Trusted::default(),
        )
        .unwrap();
    let claimed = store
        .claim(&id, &ployz_store::RunnerId::parse("runner").unwrap())
        .unwrap();
    backend::finish(store, &id, claimed);
}

#[test]
fn a_moved_tag_deploys_its_followers_pinned_to_the_new_image() {
    let (store, _) = hello(false);
    assert_eq!(
        store.followed_tags(&org(), at(0)).unwrap(),
        Vec::<String>::new()
    );

    let (store, who) = hello(true);
    assert_eq!(
        store.followed_tags(&org(), at(0)).unwrap(),
        vec![TAG.to_owned()]
    );
    let first = system(&store, &observed(Some(image('a'))));
    assert!(first.admitted.is_empty(), "{first:?}");
    assert!(store.followed_tags(&org(), at(60)).unwrap().is_empty());
    assert_eq!(
        store.followed_tags(&org(), at(295)).unwrap(),
        vec![TAG.to_owned()]
    );
    let same = system(&store, &observed(Some(image('a'))));
    assert!(same.admitted.is_empty(), "{same:?}");

    set(&store, &who, "web.env.LOG_LEVEL", json!("debug"));
    publish(&store, &who);
    let moved = system(&store, &observed(Some(image('b'))));
    let [deployed] = moved.admitted.as_slice() else {
        panic!("one Deploy: {moved:?}");
    };
    let claimed = store
        .claim(
            &deployed.deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    let hello = ServiceName::parse("hello").unwrap();
    assert_eq!(
        claimed
            .ran
            .get(&hello)
            .and_then(|pinned| pinned.ran.pin.clone()),
        Some(TagPin {
            tag: TAG.to_owned(),
            image: image('b'),
        })
    );
    assert_eq!(
        deployed.deployment.services,
        vec![hello],
        "only hello deploys"
    );
}

#[test]
fn a_failing_lookup_deploys_nothing_and_asks_again_next_round() {
    let (store, _) = hello(true);
    system(&store, &observed(Some(image('a'))));
    let failed = system(&store, &observed(None));
    assert!(failed.admitted.is_empty(), "{failed:?}");
    assert!(store.followed_tags(&org(), at(60)).unwrap().is_empty());
    assert_eq!(
        store.followed_tags(&org(), at(295)).unwrap(),
        vec![TAG.to_owned()]
    );
    let back = system(&store, &observed(Some(image('a'))));
    assert!(back.admitted.is_empty(), "{back:?}");
}

#[test]
fn a_moved_tag_waits_for_a_referenced_service_s_pending_change() {
    let (store, who) = hello(true);
    set(
        &store,
        &who,
        "hello.env.DB",
        json!("${{ db.PLOYZ_PRIVATE_DOMAIN }}"),
    );
    publish(&store, &who);
    approve_follow(&store, &who, (5, 2), ("hello", "acme/hello"));
    system(&store, &observed(Some(image('a'))));

    set(&store, &who, "db.env.LOG_LEVEL", json!("debug"));
    publish(&store, &who);
    let moved = system(&store, &observed(Some(image('b'))));
    assert!(moved.admitted.is_empty(), "{moved:?}");
    let [skipped] = moved.skipped.as_slice() else {
        panic!("one skip: {moved:?}");
    };
    assert!(skipped.reason.contains("db"), "{skipped:?}");

    deploy_all(&store, "00000000-0000-4000-8000-000000000102");
    let later = system(&store, &observed(Some(image('b'))));
    let [deployed] = later.admitted.as_slice() else {
        panic!("hello follows once db deployed: {later:?}");
    };
    assert!(
        (deployed.deployment.services).contains(&ServiceName::parse("hello").unwrap()),
        "{deployed:?}"
    );
    let after = system(&store, &observed(Some(image('b'))));
    assert!(after.admitted.is_empty(), "{after:?}");
}

#[test]
fn two_tags_moving_in_one_poll_both_deploy() {
    let (store, who) = hello(true);
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000008")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("bye").unwrap(),
                image: Some(OTHER.to_owned()),
                template: None,
            },
        )
        .unwrap();
    set(&store, &who, "bye.autoDeploy", json!(true));
    publish(&store, &who);
    approve_follow(&store, &who, (6, 1), ("bye", "acme/bye"));
    deploy_all(&store, "00000000-0000-4000-8000-000000000102");
    let other = |digest: char| {
        SystemEvent::TagObserved(TagObserved {
            tag: OTHER.to_owned(),
            image: Some(format!("{OTHER}@sha256:{}", digest.to_string().repeat(64))),
        })
    };
    system(&store, &observed(Some(image('a'))));
    system(&store, &other('a'));

    let first = system(&store, &observed(Some(image('b'))));
    let [deployed] = first.admitted.as_slice() else {
        panic!("hello deploys: {first:?}");
    };
    let second = system(&store, &other('b'));
    assert!(second.admitted.is_empty(), "bye waits: {second:?}");
    let claimed = store
        .claim(
            &deployed.deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    backend::finish(&store, &deployed.deployment.id, claimed);

    let retried = system(&store, &other('b'));
    let [deployed] = retried.admitted.as_slice() else {
        panic!("bye deploys next round: {retried:?}");
    };
    assert_eq!(
        deployed.deployment.services,
        vec![ServiceName::parse("bye").unwrap()]
    );
}

#[test]
fn a_tag_moved_back_before_the_next_poll_deploys_the_old_image_again() {
    let (store, _) = hello(true);
    system(&store, &observed(Some(image('a'))));
    let forward = system(&store, &observed(Some(image('b'))));
    let [deployed] = forward.admitted.as_slice() else {
        panic!("b deploys: {forward:?}");
    };
    let claimed = store
        .claim(
            &deployed.deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    backend::finish(&store, &deployed.deployment.id, claimed);
    let back = system(&store, &observed(Some(image('a'))));
    let [deployed] = back.admitted.as_slice() else {
        panic!("a deploys again: {back:?}");
    };
    let claimed = store
        .claim(
            &deployed.deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    let ran = claimed.ran.get(&ServiceName::parse("hello").unwrap());
    assert_eq!(
        ran.and_then(|pinned| pinned.ran.pin.as_ref())
            .map(|pin| &pin.image),
        Some(&image('a'))
    );
}

#[test]
fn a_moved_tag_leaves_a_push_waiting_for_ci_waiting() {
    let (store, who) = hello(true);
    set(&store, &who, "web.waitForCi", json!(true));
    publish(&store, &who);
    system(&store, &observed(Some(image('a'))));
    system(&store, &push(None, Some(H2), None));
    let [hold] = held(&store, &who).try_into().unwrap();
    let moved = system(&store, &observed(Some(image('b'))));
    assert_eq!(moved.admitted.len(), 1, "{moved:?}");
    assert_eq!(held(&store, &who), vec![hold]);
}

#[test]
fn an_image_rule_is_on_hold_once_its_service_runs_another_repository() {
    let (store, who) = hello(true);
    let state = |store: &ployz_store::ConfigStore| {
        let view: ployz_store::RuleView = store
            .read(
                &who,
                &ployz_store::RuleQuery {
                    environment: EnvironmentRef::default(),
                    staged: false,
                },
            )
            .unwrap();
        view.listed()
            .into_iter()
            .map(|rule| rule.state)
            .collect::<Vec<_>>()
    };
    assert_eq!(state(&store), [ployz_store::RuleState::On]);
    set(&store, &who, "hello.image", json!(OTHER));
    publish(&store, &who);
    assert_eq!(state(&store), [ployz_store::RuleState::OnHold]);
    let view: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    assert_eq!(view.changed, [ServiceName::parse("hello").unwrap()]);
}
