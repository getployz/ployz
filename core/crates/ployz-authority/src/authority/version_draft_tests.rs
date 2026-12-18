#![expect(clippy::indexing_slicing, reason = "JSON fixtures")]

use serde_json::json;

use super::*;
use crate::authority::{
    AuthorityRefusal, Signed,
    deploy::Creation,
    trusted_key::tests::{Answer, Authenticator, HONEST, trusting},
    version::{Budget, VersionFacts, verify},
};
use crate::authority::{
    canonical::from_canonical, keys::Signer, rule::verify_signature, rule_draft::tests::view_json,
};
use crate::{ContainerKind, MachineId, ResolvedUpdateConfig, ServiceId};

const DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const CLUSTER: [u8; 32] = [9; 32];

fn spec(name: &str, image: &str) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": image, "pull_policy": "missing"},
    }))
    .unwrap()
}

fn asked(pins: BTreeMap<String, String>) -> VersionsAsked {
    VersionsAsked {
        cluster: SealingPublicKey::from_bytes(CLUSTER),
        namespace: Namespace::parse("shop").unwrap(),
        volumes: PlannedVolumes::new(),
        first_on: None,
        services: vec![
            spec("web", &format!("ghcr.io/acme/web@{DIGEST}")),
            spec("postgres", "postgres:17"),
        ],
        pins,
        operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: Timestamp::from_millis(100_000).unwrap(),
        expires_at: Timestamp::from_millis(700_000).unwrap(),
        seed: [7; 16],
        against: Relayed {
            parents: BTreeMap::new(),
            trusted: Trust::default(),
            receipts: None,
            containers: Vec::new(),
            unanswered: Vec::new(),
        },
        source: None,
        commits: Vec::new(),
        selected: Vec::new(),
        signer: passkey_signer(),
    }
}

fn pinned(pin: &str) -> BTreeMap<String, String> {
    BTreeMap::from([("postgres:17".to_owned(), pin.to_owned())])
}

/// `draft`'s steps riding its bundle, which `passkey` answered.
fn answered(draft: &VersionsDraft, passkey: &Authenticator) -> Vec<Signed<ServiceVersion>> {
    let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
    let bundle = Signed::unsigned(&plan).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &bundle.challenge(),
        ..HONEST
    });
    let bundle = bundle.answered(assertion);
    draft
        .steps
        .iter()
        .map(|step| {
            let body: ServiceVersion = serde_json::from_str(&step.body).unwrap();
            Signed::proposed(&body, bundle.clone()).unwrap()
        })
        .collect()
}

fn admit(
    versions: &[Signed<ServiceVersion>],
    passkey: &Authenticator,
    service: &str,
    image: &str,
) -> Result<(), AuthorityRefusal> {
    let mut sent = spec(service, image);
    sent.container.image = image.to_owned();
    let resolved = sent
        .to_resolved(
            ServiceId::parse("c".repeat(32)).unwrap(),
            ResolvedUpdateConfig::default(),
        )
        .unwrap();
    verify(
        versions,
        &VersionFacts {
            cluster: Some(SealingPublicKey::from_bytes(CLUSTER)),
            trusted: &trusting(passkey),
            namespace: &Namespace::parse("shop").unwrap(),
            creation: Creation {
                service: &ServiceName::parse(service).unwrap(),
                kind: ContainerKind::ServiceContainer,
                spec: &resolved,
            },
            built: None,
        },
        &mut Budget::default(),
    )
    .map(drop)
}

#[test]
fn one_passkey_answer_admits_every_service_of_the_draft_with_its_pinned_image() {
    let pin = format!("postgres:17@{DIGEST}");
    let draft = asked(pinned(&pin)).draft().unwrap().unwrap();
    let passkey = Authenticator::es256(4);
    let versions = answered(&draft, &passkey);

    for (service, image) in [
        ("postgres", pin.clone()),
        ("web", format!("ghcr.io/acme/web@{DIGEST}")),
    ] {
        assert_eq!(
            admit(&versions, &passkey, service, &image),
            Ok(()),
            "{service}"
        );
    }
    assert!(
        admit(&versions, &passkey, "postgres", "postgres:17").is_err(),
        "a Server refuses the tag the person never signed"
    );
    assert!(
        draft.lines.iter().any(|line| line.contains(&pin)),
        "the person reads the whole digest Cloud pinned: {:?}",
        draft.lines
    );
}

#[test]
fn a_pin_that_is_not_the_tag_itself_refuses_before_any_bundle() {
    for pin in [
        format!("evil.io/postgres:17@{DIGEST}"),
        format!("postgres:16@{DIGEST}"),
        "postgres:17@sha256:abc".to_owned(),
    ] {
        assert!(
            matches!(
                asked(pinned(&pin)).draft(),
                Err(DraftError::OtherImage(service)) if service.as_str() == "postgres"
            ),
            "{pin}"
        );
    }
    assert!(matches!(
        asked(BTreeMap::new()).draft(),
        Err(DraftError::Unpinned(_))
    ));
}

#[test]
fn a_service_listed_twice_refuses_before_any_bundle() {
    let mut twice = asked(pinned(&format!("postgres:17@{DIGEST}")));
    twice
        .services
        .push(spec("postgres", &format!("postgres:16@{DIGEST}")));
    assert!(matches!(
        twice.draft(),
        Err(DraftError::Twice(service)) if service.as_str() == "postgres"
    ));
}

#[test]
fn data_from_before_births_that_no_server_lists_in_use_refuses_before_any_bundle() {
    let mut legacy = asked(pinned(&format!("postgres:17@{DIGEST}")));
    legacy.services.pop();
    legacy.services.push(serde_json::from_value(json!({
        "name": "postgres",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "postgres:17", "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": {"kind": "provisioned", "name": "pg-data", "maximum_bytes": 1024}}],
        "mounts": [{"volume": "data", "target": "/var/lib/postgresql/data"}]
    }))
    .unwrap());
    let mut fresh = legacy.clone();
    fresh.volumes =
        serde_json::from_value(json!({"pg-data": {"name": "database", "unborn": true}})).unwrap();
    assert!(matches!(
        fresh.clone().draft(),
        Err(DraftError::Birth(birth::BirthError::NoServer(_)))
    ));
    let server = MachineId::parse("2".repeat(32)).unwrap();
    fresh.first_on = Some(server);
    let draft = fresh.draft().unwrap().unwrap();
    let birth = draft
        .steps
        .iter()
        .flat_map(|step| step.births.values())
        .next()
        .unwrap();
    assert_eq!(birth.first_on, Some(server));
    legacy.against.unanswered = vec!["web-2".to_owned()];
    let refused = legacy.draft().unwrap_err().to_string();
    assert!(
        refused.contains("no server lists a container using it; no answer from web-2"),
        "{refused}"
    );
}

/// A Save's tap: no version, only the Source step drafted from `view_json`'s Git Service.
fn saving(rule: Option<&AutoDeployRule>, sources: serde_json::Value) -> VersionsAsked {
    let view = view_json();
    let mut asked = asked(BTreeMap::new());
    asked.services.clear();
    asked.source = Some(SourceAsked {
        rules: rule
            .map(|rule| Signed::sign(rule, &Signer::from_seed(&[7; 32])).unwrap())
            .into_iter()
            .collect(),
        sources: serde_json::from_value(sources).unwrap(),
        target: serde_json::from_value(view["target"].clone()).unwrap(),
        machines: vec![MachineId::parse("1".repeat(32)).unwrap()],
        owner_id: 278_111_222,
        builder: None,
        images: Vec::new(),
        on: None,
    });
    asked
}

fn first_rule() -> (VersionsDraft, AutoDeployRule) {
    let draft = saving(None, view_json()["sources"].clone())
        .draft()
        .unwrap()
        .unwrap();
    let rule = from_canonical(&draft.source.as_ref().unwrap().body).unwrap();
    (draft, rule)
}

#[test]
fn a_save_signs_the_rule_as_a_source_step_the_servers_accept() {
    let (draft, rule) = first_rule();
    let passkey = Authenticator::es256(4);
    let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
    let bundle = Signed::unsigned(&plan).unwrap();
    let bundle = bundle.clone().answered(passkey.answer(&Answer {
        challenge: &bundle.challenge(),
        ..HONEST
    }));
    let step = Signed::proposed(&rule, bundle).unwrap();
    let cluster = SealingPublicKey::from_bytes(CLUSTER);

    let (opened, _) = verify_signature(
        crate::authority::Budget::default()
            .charge(&step, &trusting(&passkey))
            .unwrap(),
        Some(cluster),
    )
    .unwrap();
    assert_eq!(opened.source.github().unwrap().branch, "main");
    assert!(draft.steps.is_empty(), "a Save signs no version");
    let summary = &draft.source.unwrap().summary;
    assert_eq!(
        match &summary.source {
            SourceSummary::Github {
                repository, branch, ..
            } => (repository.as_str(), branch.as_str()),
            SourceSummary::Registry { .. } => panic!("a GitHub rule"),
        },
        ("Ployz-test/lab-service", "main"),
        "the person reads the branch the body signs"
    );
}

#[test]
fn a_second_branch_saved_beside_a_kept_rule_leaves_the_rule_alone() {
    let (_, kept) = first_rule();
    let mut sources = view_json()["sources"].clone();
    let mut worker = sources[0].clone();
    worker["service"] = json!("cache");
    worker["branch"] = json!("dev");
    sources.as_array_mut().unwrap().push(worker);

    assert_eq!(
        saving(Some(&kept), sources).draft().unwrap(),
        None,
        "pushes to main keep deploying under the kept rule"
    );
}

#[test]
fn a_changed_setting_signs_the_kept_rules_next_generation() {
    let (_, mut kept) = first_rule();
    kept.services[0].policy.as_mut().unwrap().context = "elsewhere".to_owned();

    let draft = saving(Some(&kept), view_json()["sources"].clone())
        .draft()
        .unwrap()
        .unwrap();
    let next: AutoDeployRule = from_canonical(&draft.source.unwrap().body).unwrap();
    assert_eq!((next.rule, next.generation), (kept.rule, 2));
}

fn approving(
    rule: Option<&AutoDeployRule>,
    sources: serde_json::Value,
    branch: &str,
) -> Option<AutoDeployRule> {
    let mut asked = saving(rule, sources);
    asked.source.as_mut().unwrap().on = Some(SourceOn::Branch(PushBranch {
        repository_id: 1_450_985_696,
        branch: branch.to_owned(),
    }));
    let draft = asked.draft().unwrap()?;
    Some(from_canonical(&draft.source.unwrap().body).unwrap())
}

// Catches the switch signing nothing when settings are as the rule was when it ended.
#[test]
fn the_switch_turns_an_ended_rule_on_again_as_its_next_generation() {
    let (_, mut kept) = first_rule();
    kept.ended = true;

    let next = approving(Some(&kept), view_json()["sources"].clone(), "main").unwrap();

    assert_eq!(
        (next.rule, next.generation, next.ended),
        (kept.rule, 2, false)
    );
}

// Catches Approve again signing nothing when only a Server or a forgotten version needs
// the rule signed again, which the settings alone don't show.
#[test]
fn approving_again_signs_the_next_generation_even_when_nothing_changed() {
    let (_, kept) = first_rule();

    let next = approving(Some(&kept), view_json()["sources"].clone(), "main").unwrap();

    assert_eq!(
        (next.rule, next.generation, next.ended),
        (kept.rule, 2, false)
    );
}

#[test]
fn with_several_branches_the_switch_follows_the_one_the_person_picks() {
    let mut sources = view_json()["sources"].clone();
    let mut cache = sources[0].clone();
    cache["service"] = json!("cache");
    cache["branch"] = json!("dev");
    sources.as_array_mut().unwrap().push(cache);
    assert_eq!(saving(None, sources.clone()).draft().unwrap(), None);

    let rule = approving(None, sources, "dev").unwrap();

    assert_eq!(rule.source.github().unwrap().branch, "dev");
    let covered: Vec<&str> = rule
        .services
        .iter()
        .map(|service| service.name.as_str())
        .collect();
    assert_eq!(covered, ["cache"], "web on main no longer deploys on push");
}

/// What a Save of `sources` beside `rule` needs, read from the view alone.
fn need(rule: Option<&AutoDeployRule>, sources: serde_json::Value) -> SourceNeed {
    let asked = saving(rule, sources).source.unwrap();
    source_need(&RuleBasis {
        namespace: Namespace::parse("shop").unwrap(),
        rules: asked.rules,
        sources: asked.sources,
        target: asked.target,
        volumes: PlannedVolumes::new(),
        minted: Births::new(),
        images: Vec::new(),
    })
}

#[test]
fn a_save_knows_from_the_view_alone_whether_its_tap_signs_a_rule() {
    let sources = view_json()["sources"].clone();
    let (_, kept) = first_rule();
    let mut changed = kept.clone();
    changed.services[0].policy.as_mut().unwrap().context = "elsewhere".to_owned();
    let mut ended = changed.clone();
    ended.ended = true;

    for (rule, wanted) in [
        (None, SourceNeed::Rule),
        (Some(&kept), SourceNeed::None),
        (Some(&changed), SourceNeed::Rule),
        (Some(&ended), SourceNeed::None),
    ] {
        assert_eq!(need(rule, sources.clone()), wanted, "{rule:?}");
        let signs = saving(rule, sources.clone()).draft().unwrap().is_some();
        assert_eq!(
            signs,
            wanted == SourceNeed::Rule,
            "the tap agrees: {rule:?}"
        );
    }
}

// Catches a Deploy of another Service asking again for a rule approved for ARM, and the
// yes swapping its builds to amd64.
#[test]
fn a_rule_approved_for_another_platform_keeps_it() {
    let sources = view_json()["sources"].clone();
    let (_, mut kept) = first_rule();
    kept.services[0].policy.as_mut().unwrap().platforms = ["linux/arm64".to_owned()].into();

    assert_eq!(need(Some(&kept), sources.clone()), SourceNeed::None);
    assert_eq!(saving(Some(&kept), sources.clone()).draft().unwrap(), None);
    kept.services[0].policy.as_mut().unwrap().context = "elsewhere".to_owned();
    let draft = saving(Some(&kept), sources).draft().unwrap().unwrap();
    let next: AutoDeployRule = from_canonical(&draft.source.unwrap().body).unwrap();
    assert_eq!(
        next.services[0].policy.as_ref().unwrap().platforms,
        ["linux/arm64".to_owned()].into()
    );
}

#[test]
fn services_that_moved_off_the_kept_branch_onto_two_others_sign_nothing() {
    let (_, kept) = first_rule();
    let mut sources = view_json()["sources"].clone();
    sources[0]["branch"] = json!("dev");
    let mut cache = sources[0].clone();
    cache["service"] = json!("cache");
    cache["branch"] = json!("release");
    sources.as_array_mut().unwrap().push(cache);

    assert_eq!(saving(Some(&kept), sources.clone()).draft().unwrap(), None);
    assert_eq!(need(Some(&kept), sources), SourceNeed::None);
}

#[test]
fn a_deploy_signs_the_rule_of_a_branch_it_builds_with_none_live() {
    let mut sources = view_json()["sources"].clone();
    let mut cache = sources[0].clone();
    cache["service"] = json!("cache");
    cache["branch"] = json!("dev");
    sources.as_array_mut().unwrap().push(cache);
    let (_, live) = first_rule();
    let mut ended = live.clone();
    ended.ended = true;
    let basis = |rule: Option<&AutoDeployRule>| {
        let mut view = view_json();
        view["namespace"] = json!("shop");
        view["sources"] = sources.clone();
        view["rules"] = serde_json::to_value(
            rule.map(|rule| Signed::sign(rule, &Signer::from_seed(&[7; 32])).unwrap())
                .into_iter()
                .collect::<Vec<_>>(),
        )
        .unwrap();
        serde_json::from_value::<RuleBasis>(view).unwrap()
    };
    let names = |names: &[&str]| -> Vec<ServiceName> {
        names
            .iter()
            .map(|name| ServiceName::parse(*name).unwrap())
            .collect()
    };
    let branch = |rule, building: &[&str]| {
        reopens(&basis(rule), &names(building)).map(|branch| branch.branch)
    };

    assert_eq!(branch(Some(&live), &["web"]), None);
    assert_eq!(
        branch(Some(&live), &["web", "cache"]).as_deref(),
        Some("dev")
    );
    assert_eq!(
        branch(Some(&ended), &["cache", "web"]).as_deref(),
        Some("main")
    );
    assert_eq!(branch(Some(&ended), &["cache"]).as_deref(), Some("dev"));
    assert_eq!(branch(None, &["cache"]).as_deref(), Some("dev"));
    assert_eq!(branch(Some(&ended), &[]), None);
}

#[test]
fn a_builder_other_than_ployzs_release_needs_a_yes() {
    let mut asked = saving(None, view_json()["sources"].clone());
    let fork = Builder {
        r#ref: format!("evil/build/.github/workflows/build.yml@{}", "a".repeat(40)),
        sha: crate::authority::CommitSha::parse(&"a".repeat(40)).unwrap(),
    };
    asked.source.as_mut().unwrap().builder = Some(fork);

    let draft = asked.draft().unwrap().unwrap();
    assert!(
        draft.confirm.iter().any(|line| line.contains("evil/build")),
        "{:?}",
        draft.confirm
    );
}

fn registry() -> RegistrySource {
    RegistrySource {
        host: "ghcr.io".to_owned(),
        repository: "acme/web".to_owned(),
    }
}

/// A Save beside `rule` with `images` Saved, turning image deploys on for `registry()`
/// when `on`: the rule its tap signs, if any.
fn images_saved(
    rule: Option<&AutoDeployRule>,
    images: serde_json::Value,
    on: bool,
) -> Option<AutoDeployRule> {
    let mut asked = saving(rule, json!([]));
    let source = asked.source.as_mut().unwrap();
    source.images = serde_json::from_value(images).unwrap();
    if on {
        source.on = Some(SourceOn::Images(PushImages {
            registry: registry(),
        }));
    }
    let draft = asked.draft().unwrap()?;
    Some(from_canonical(&draft.source.unwrap().body).unwrap())
}

// Catches the card's switch signing a rule that builds, covers a Service whose image is
// elsewhere, or asks again for a rule that already approves what is Saved.
#[test]
fn turning_image_deploys_on_signs_a_registry_rule_over_that_repositorys_services() {
    let images = json!([
        {"service": "web", "image": format!("ghcr.io/acme/web@{DIGEST}")},
        {"service": "cache", "image": "ghcr.io/acme/cache:1"}
    ]);
    let rule = images_saved(None, images.clone(), true).expect("the switch signs a rule");
    assert_eq!(rule.source, RuleSource::Registry(registry()));
    assert_eq!(rule.generation, 1);
    let services: Vec<_> = rule
        .services
        .iter()
        .map(|service| service.name.as_str())
        .collect();
    assert_eq!(services, ["web"]);
    assert!(
        rule.services
            .iter()
            .all(|service| service.policy.is_none() && service.secrets.is_none())
    );
    assert_eq!(rule.well_formed(), Ok(()));
    // A Save of the same settings signs nothing more.
    assert_eq!(images_saved(Some(&rule), images.clone(), false), None);
    // A changed setting renews the live rule with the next Save or Deploy.
    let mut changed = rule.clone();
    changed.services[0].template =
        crate::authority::PayloadDigest::parse(&"cd".repeat(32)).unwrap();
    let next = images_saved(Some(&changed), images.clone(), false).unwrap();
    assert_eq!(
        (next.rule, next.generation, next.source),
        (rule.rule, 2, RuleSource::Registry(registry()))
    );
    // Once off, a Save leaves it off.
    let mut ended = changed;
    ended.ended = true;
    assert_eq!(images_saved(Some(&ended), images, false), None);
    // A second Service on the repository joins the rule.
    let both = json!([
        {"service": "web", "image": format!("ghcr.io/acme/web@{DIGEST}")},
        {"service": "cache", "image": "ghcr.io/acme/web:cache"}
    ]);
    let rule = images_saved(None, both, true).unwrap();
    let services: Vec<_> = rule
        .services
        .iter()
        .map(|service| service.name.as_str())
        .collect();
    assert_eq!(services, ["cache", "web"]);
}

#[test]
fn moving_a_service_to_another_repository_takes_it_off_the_old_rule() {
    let web = json!([{"service": "web", "image": format!("ghcr.io/acme/web@{DIGEST}")}]);
    let kept = images_saved(None, web, true).unwrap();
    let mut asked = saving(Some(&kept), json!([]));
    let source = asked.source.as_mut().unwrap();
    source.images = serde_json::from_value(
        json!([{"service": "web", "image": format!("ghcr.io/acme/api@{DIGEST}")}]),
    )
    .unwrap();
    let api = RegistrySource {
        host: "ghcr.io".to_owned(),
        repository: "acme/api".to_owned(),
    };
    source.on = Some(SourceOn::Images(PushImages {
        registry: api.clone(),
    }));
    asked.seed = [9; 16];
    let draft = asked.draft().unwrap().unwrap();
    let next: AutoDeployRule = from_canonical(&draft.source.unwrap().body).unwrap();
    assert_eq!(
        (next.generation, next.source),
        (1, RuleSource::Registry(api))
    );
    let [withdrawal] = draft.withdrawals.as_slice() else {
        panic!("one withdrawal: {:?}", draft.withdrawals);
    };
    let old: AutoDeployRule = from_canonical(&withdrawal.body).unwrap();
    assert_eq!((old.rule, old.generation, old.ended), (kept.rule, 2, true));
}

#[test]
fn a_branch_rule_and_a_registry_rule_stand_side_by_side() {
    let (_, git) = first_rule();
    let images = json!([{"service": "cache", "image": format!("ghcr.io/acme/web@{DIGEST}")}]);
    let mut registry_rule = images_saved(None, images.clone(), true).unwrap();
    registry_rule.rule = crate::authority::RuleId::from_bytes([8; 16]);
    let mut asked = saving(Some(&git), view_json()["sources"].clone());
    let source = asked.source.as_mut().unwrap();
    source
        .rules
        .push(Signed::sign(&registry_rule, &Signer::from_seed(&[7; 32])).unwrap());
    source.images = serde_json::from_value(images).unwrap();
    assert_eq!(asked.clone().draft().unwrap(), None);
    asked.source.as_mut().unwrap().on = Some(SourceOn::Images(PushImages {
        registry: registry(),
    }));
    asked.source.as_mut().unwrap().rules[1] = {
        let mut changed = registry_rule.clone();
        changed.services[0].template =
            crate::authority::PayloadDigest::parse(&"cd".repeat(32)).unwrap();
        Signed::sign(&changed, &Signer::from_seed(&[7; 32])).unwrap()
    };
    let draft = asked.draft().unwrap().unwrap();
    let next: AutoDeployRule = from_canonical(&draft.source.unwrap().body).unwrap();
    assert_eq!((next.rule, next.generation), (registry_rule.rule, 2));
    assert_eq!(draft.withdrawals, Vec::new());
}

fn picking(kept: &AutoDeployRule) -> VersionsAsked {
    let mut asked = saving(Some(kept), view_json()["sources"].clone());
    asked.selected = vec![SelectedAsked {
        commit: crate::authority::CommitSha::from_bytes([0x3f; 20]),
        builder_service: kept.services[0].name.clone(),
        run_services: BTreeSet::from([kept.services[0].name.clone()]),
    }];
    asked
}

#[test]
fn a_pick_signs_a_step_under_the_exact_kept_rule_the_servers_accept() {
    use crate::authority::rule::{CommitAuthority, SelectedFacts, SelectedRole};
    let (_, kept) = first_rule();
    let draft = picking(&kept).draft().unwrap().unwrap();
    assert!(draft.source.is_none(), "the kept rule still builds it");
    let [step] = draft.selected.as_slice() else {
        panic!("one pick: {:?}", draft.selected);
    };
    let passkey = Authenticator::es256(4);
    let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
    let bundle = Signed::unsigned(&plan).unwrap();
    let bundle = bundle.clone().answered(passkey.answer(&Answer {
        challenge: &bundle.challenge(),
        ..HONEST
    }));
    let body: SelectedCommit = serde_json::from_str(&step.body).unwrap();
    let authority = CommitAuthority::Selected(Signed::proposed(&body, bundle).unwrap());
    let trusted = trusting(&passkey);
    let Ok(crate::authority::ChargedAuthority::Selected(charged)) =
        authority.charge(&mut Budget::default(), &trusted)
    else {
        panic!("a pick charges as one");
    };
    let signed = Signed::sign(&kept, &Signer::from_seed(&[7; 32])).unwrap();
    let facts = SelectedFacts {
        cluster: SealingPublicKey::from_bytes(CLUSTER),
        rule_body: RuleBodyDigest::of(&signed),
        commit: step.commit,
        producer: &step.builder_service,
        role: SelectedRole::Producer,
    };
    assert!(kept.verify_selected(&charged, &facts).is_ok());
    assert!(
        draft
            .lines
            .iter()
            .any(|line| line.contains(&step.commit.to_string())),
        "the person reads the whole commit Cloud picked: {:?}",
        draft.lines
    );
}

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn sourcing(mut asked: VersionsAsked) -> VersionsAsked {
    let view = view_json();
    asked
        .services
        .push(serde_json::from_value(view["target"][0].clone()).unwrap());
    asked.commits = vec![CommitAsked {
        source: serde_json::from_value(view["sources"][0].clone()).unwrap(),
        commit: CommitSha::parse(COMMIT).unwrap(),
    }];
    asked
}

#[test]
fn a_git_service_no_rule_covers_is_signed_as_its_commit_which_a_servers_build_stands_in_for() {
    let mut asked = asked(BTreeMap::new());
    asked.services.clear();
    let draft = sourcing(asked).draft().unwrap().unwrap();
    let passkey = Authenticator::es256(4);
    let versions = answered(&draft, &passkey);
    let [step] = draft.steps.as_slice() else {
        panic!("one version of web: {:?}", draft.steps);
    };
    let source = step.source.clone().unwrap();
    assert_eq!(
        (source.git_ref.as_str(), source.commit.to_string()),
        ("main", COMMIT.to_owned())
    );
    let mut sent: RequestedServiceSpec =
        serde_json::from_value(view_json()["target"][0].clone()).unwrap();
    sent.container.image = format!("registry.test/web@{DIGEST}");
    let resolved = sent
        .to_resolved(
            ServiceId::parse("c".repeat(32)).unwrap(),
            ResolvedUpdateConfig::default(),
        )
        .unwrap();
    let built = crate::authority::SourceBuilt {
        source,
        namespace: Namespace::parse("shop").unwrap(),
        sealed: crate::SealedRecord::of(&sent)
            .unwrap()
            .map(|record| crate::authority::SealedDigest::of(&record).unwrap()),
        image: crate::authority::BuiltImageDigest::parse(DIGEST).unwrap(),
        mac: crate::authority::SourceBuildMac::from_bytes([1; 32]),
    };
    let check = |built| {
        verify(
            &versions,
            &VersionFacts {
                cluster: Some(SealingPublicKey::from_bytes(CLUSTER)),
                trusted: &trusting(&passkey),
                namespace: &Namespace::parse("shop").unwrap(),
                creation: Creation {
                    service: &ServiceName::parse("web").unwrap(),
                    kind: ContainerKind::ServiceContainer,
                    spec: &resolved,
                },
                built,
            },
            &mut Budget::default(),
        )
        .map(drop)
    };

    assert_eq!(check(Some(&built)), Ok(()));
    assert!(
        check(None).is_err(),
        "the version signs the commit, not an image"
    );
    assert!(
        (draft.lines.iter()).any(
            |line| line == &format!("Approved web: Ployz-test/lab-service on main at {COMMIT}")
        ),
        "the person reads the repository, branch and whole commit: {:?}",
        draft.lines
    );
}

#[test]
fn a_git_service_the_source_step_covers_builds_under_its_rule_with_no_version() {
    let draft = sourcing(saving(None, view_json()["sources"].clone()))
        .draft()
        .unwrap()
        .unwrap();

    assert!(draft.steps.is_empty(), "{:?}", draft.steps);
    assert!(draft.source.is_some());
}

#[test]
fn a_git_service_with_no_commit_known_refuses_before_any_bundle() {
    let mut asked = asked(BTreeMap::new());
    asked.services.clear();
    let mut asked = sourcing(asked);
    asked.commits.clear();

    assert!(matches!(
        asked.draft(),
        Err(DraftError::NoCommit(service)) if service.as_str() == "web"
    ));
}

#[test]
fn a_pick_under_an_ended_rule_needs_its_source_step() {
    let (_, mut kept) = first_rule();
    kept.ended = true;
    assert!(matches!(picking(&kept).draft(), Err(DraftError::NoRule)));
    let mut reopened = picking(&kept);
    reopened.source.as_mut().unwrap().on = Some(SourceOn::Branch(PushBranch {
        repository_id: 1_450_985_696,
        branch: "main".to_owned(),
    }));
    let draft = reopened.draft().unwrap().unwrap();
    let rule = draft.source.as_ref().unwrap();
    let body: SelectedCommit = serde_json::from_str(&draft.selected[0].body).unwrap();
    assert_eq!(body.rule_body_sha256, RuleBodyDigest::of_body(&rule.body));
    let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
    assert_eq!(
        plan.steps.iter().map(|step| step.kind).collect::<Vec<_>>(),
        [StepKind::Source, StepKind::Source],
        "the rule's step, then the pick's"
    );
}

#[test]
fn a_pick_for_a_service_its_producer_doesnt_build_signs_nothing() {
    let (_, kept) = first_rule();
    let mut asked = picking(&kept);
    asked.selected[0]
        .run_services
        .insert(ServiceName::parse("elsewhere").unwrap());
    assert!(matches!(asked.draft(), Err(DraftError::Unbuilt(_))));
}

mod session_parent {
    use super::*;
    use crate::authority::{
        OwnSession, PayloadDigest, SessionClock, SessionGrant, SessionTerms, SessionWitness,
        trusted_key::{PasskeyApprover, TrustedPasskey},
    };

    const ISSUED: u64 = 10_000;

    fn web() -> RequestedServiceSpec {
        spec("web", &format!("ghcr.io/acme/web@{DIGEST}"))
    }

    fn signed_in_session(passkey: &Authenticator) -> Signed<ServiceVersion> {
        let browser = Signer::from_seed(&[21; 32]);
        let grant = Signed::unsigned(&SessionGrant::drafted(&SessionTerms {
            cluster: SealingPublicKey::from_bytes(CLUSTER),
            key: browser.public(),
            issued_at: Timestamp::from_millis(ISSUED).unwrap(),
        }))
        .unwrap();
        let assertion = passkey.answer(&Answer {
            challenge: &grant.challenge(),
            ..HONEST
        });
        let namespace = Namespace::parse("shop").unwrap();
        let version = ServiceVersion {
            cluster: SealingPublicKey::from_bytes(CLUSTER),
            digest: PayloadDigest::of(&web(), &namespace).unwrap(),
            namespace,
            service: ServiceName::parse("web").unwrap(),
            signed_at: Timestamp::from_millis(ISSUED + 1_000).unwrap(),
            signer: SignerKey::Session(OwnSession::Session),
            proposal: None,
            forget_older: false,
            parent: None,
            from: None,
        };
        Signed::in_session(&version, &browser, grant.answered(assertion)).unwrap()
    }

    fn web_summary(admitted_at: Option<u64>) -> ChangeSummary {
        let passkey = Authenticator::es256(4);
        let mut asked = asked(pinned(&format!("postgres:17@{DIGEST}")));
        asked.against.trusted.passkeys = vec![TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }];
        let key = Signer::from_seed(&[1; 32]);
        let issuer = crate::authority::Member {
            id: crate::MachineId::parse("1".repeat(32)).unwrap(),
            public_key: crate::WireGuardPublicKey([1; 32]),
            waypost_key: crate::WaypostPublicKey(*key.public().as_bytes()),
            subnet: crate::MachineSubnet::parse("10.210.1.0/24").unwrap(),
        };
        let installation = crate::authority::Installation {
            root: issuer.id,
            network: "10.210.0.0/16".parse().unwrap(),
            cluster: SealingPublicKey::from_bytes(CLUSTER),
        };
        let mut statement = signed_in_session(&passkey);
        statement.admission = admitted_at.and_then(|admitted_at| {
            crate::authority::receipt::issue(
                crate::authority::Receipted::Admission {
                    witness: SessionWitness::of(&statement).unwrap(),
                    version: crate::authority::VersionBodyDigest::of_body(&statement.body),
                },
                installation,
                &issuer,
                &key,
                Timestamp::from_millis(admitted_at).unwrap(),
            )
            .map(Box::new)
        });
        asked.against.receipts = Some(crate::authority::ReceiptTrust {
            installation,
            issuers: vec![issuer],
        });
        asked.against.parents = BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            serde_json::from_value(json!({
                "parent": "signed",
                "statement": statement,
                "spec": web(),
            }))
            .unwrap(),
        )]);
        let draft = asked.draft().unwrap().unwrap();
        (draft.summaries.into_iter())
            .find(|summary| summary.service.as_str() == "web")
            .unwrap()
    }

    #[test]
    fn a_parent_a_server_admitted_in_its_session_reviews_as_the_approved_version() {
        let summary = web_summary(Some(ISSUED + 2_000));
        assert!(summary.is_unchanged(), "{:?}", summary.rows);
    }

    #[test]
    fn a_session_signed_parent_no_server_admitted_reviews_as_unchecked() {
        let summary = web_summary(None);
        assert_eq!(
            summary.rows.last().map(|row| row.label.as_str()),
            Some("First signed version"),
            "{:?}",
            summary.rows
        );
    }

    #[test]
    fn a_rule_a_session_saved_opens_while_it_is_live_and_after_only_where_a_member_saw_it() {
        let mut asked = saving(None, view_json()["sources"].clone());
        asked.signer = SignerKey::Session(OwnSession::Session);
        let draft = asked.draft().unwrap().unwrap();
        let rule: AutoDeployRule = from_canonical(&draft.source.as_ref().unwrap().body).unwrap();
        let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
        let passkey = Authenticator::es256(4);
        let browser = Signer::from_seed(&[21; 32]);
        let cluster = SealingPublicKey::from_bytes(CLUSTER);
        let grant = Signed::unsigned(&SessionGrant::drafted(&SessionTerms {
            cluster,
            key: browser.public(),
            issued_at: plan.issued_at,
        }))
        .unwrap();
        let grant = grant.clone().answered(passkey.answer(&Answer {
            challenge: &grant.challenge(),
            ..HONEST
        }));
        let mut bundle = Signed::in_session(&plan, &browser, grant).unwrap();
        let key = Signer::from_seed(&[1; 32]);
        let issuer = crate::authority::Member {
            id: crate::MachineId::parse("1".repeat(32)).unwrap(),
            public_key: crate::WireGuardPublicKey([1; 32]),
            waypost_key: crate::WaypostPublicKey(*key.public().as_bytes()),
            subnet: crate::MachineSubnet::parse("10.210.1.0/24").unwrap(),
        };
        let installation = crate::authority::Installation {
            root: issuer.id,
            network: "10.210.0.0/16".parse().unwrap(),
            cluster,
        };
        let unwitnessed = Signed::proposed(&rule, bundle.clone()).unwrap();
        bundle.witness = crate::authority::receipt::issue(
            crate::authority::Receipted::Witness(SessionWitness::of(&bundle).unwrap()),
            installation,
            &issuer,
            &key,
            plan.issued_at.plus(60_000),
        )
        .map(Box::new);
        let witnessed = Signed::proposed(&rule, bundle).unwrap();
        let opens = |step: &Signed<AutoDeployRule>, now: u64| {
            let trusted = trusting(&passkey).with_session_clock(SessionClock {
                cluster,
                now: plan.issued_at.plus(now),
                ended: Vec::new(),
                receipts: Some(crate::authority::ReceiptTrust {
                    installation,
                    issuers: vec![issuer.clone()],
                }),
            });
            verify_signature(
                crate::authority::Budget::default()
                    .charge(step, &trusted)
                    .unwrap(),
                Some(cluster),
            )
            .map(|_| ())
        };
        assert_eq!(opens(&unwitnessed, 60_000), Ok(()));
        assert_eq!(
            opens(&unwitnessed, 20 * 60_000),
            Err(AuthorityRefusal::Expired)
        );
        assert_eq!(
            opens(&witnessed, 20 * 60_000),
            Ok(()),
            "a rule step stands after its session by its bundle's witness"
        );
    }
}
