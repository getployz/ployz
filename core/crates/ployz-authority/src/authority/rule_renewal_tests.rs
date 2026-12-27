use serde_json::json;

use super::*;
use crate::OperationId;
use crate::authority::{
    Budget, SourceSummary,
    keys::{OwnPrompt, Signer},
    patch_versions::PatchVersionsAsked,
    proposal::ProposalApproval,
    rule::verify_signature,
    trusted_key::tests::{Answer, Authenticator, HONEST, trusting},
};

const CLUSTER: SealingPublicKey = SealingPublicKey::from_bytes([9; 32]);
const PASSKEY: SignerKey = SignerKey::Passkey(OwnPrompt::Passkey);
const SHOP: u64 = 7;

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn namespace() -> Namespace {
    Namespace::parse("shop--production").unwrap()
}

fn name(name: &str) -> ServiceName {
    ServiceName::parse(name).unwrap()
}

fn machine(digit: &str) -> MachineId {
    MachineId::parse(digit.repeat(32)).unwrap()
}

/// Service `name` as its build runs it, greeting with `greeting`.
fn spec(name: &str, greeting: &str) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {
            "image": format!("ployz-build/{name}@sha256:{}", "1".repeat(64)),
            "pull_policy": "missing",
            "environment": {"GREETING": greeting},
        },
    }))
    .unwrap()
}

fn added(name: &str, branch: &str) -> AddedFromGithub {
    let mut spec = spec(name, "new");
    spec.container.image = pending_image(&name);
    AddedFromGithub {
        spec,
        source: ServiceSource {
            repository: "acme/shop".to_owned(),
            repository_id: SHOP,
            owner_id: 70,
            branch: branch.to_owned(),
            root_dir: format!("/apps/{name}"),
            build: ServiceBuildConfig::default(),
        },
    }
}

fn asked(held: Vec<RuleInstall>) -> RulesAsked {
    RulesAsked {
        held,
        machines: vec![machine("1"), machine("2")],
        running: Vec::new(),
        removed: BTreeSet::new(),
        added: Vec::new(),
        turned_on: Vec::new(),
        present: None,
        repositories: Vec::new(),
        seed: RuleId::from_bytes([3; 16]),
    }
}

fn sign(asked: &RulesAsked, landing: &[RequestedServiceSpec]) -> Vec<RuleToSign> {
    let namespace = namespace();
    let signing = asked
        .draft((CLUSTER, &namespace), landing, (at(5_000), PASSKEY))
        .unwrap();
    for sign in &signing {
        // What a Server checks before it holds the rule, from what the wire carries of it.
        let wire = serde_json::to_value(&sign.templates).unwrap();
        let received: BTreeMap<ServiceName, RequestedServiceSpec> =
            serde_json::from_value(wire).unwrap();
        let templates: Vec<_> = (received.iter())
            .map(|(name, spec)| (name.clone(), template(spec, &namespace).unwrap()))
            .collect();
        let approved: Vec<_> = (sign.rule.services.iter())
            .map(|service| (service.name.clone(), service.template))
            .collect();
        assert_eq!(templates, approved);
        sign.rule.well_formed().unwrap();
    }
    signing
}

/// `sign` as a Server holds it once signed.
fn held(sign: &RuleToSign) -> RuleInstall {
    RuleInstall {
        rule: Signed::sign(&sign.rule, &Signer::from_seed(&[7; 32])).unwrap(),
        templates: sign.templates.clone(),
    }
}

/// The rule web and api of one branch ship under.
fn shop() -> RuleToSign {
    let mut asked = asked(Vec::new());
    asked.added = vec![added("web", "main"), added("api", "main")];
    let [rule] = sign(&asked, &[]).try_into().unwrap();
    rule
}

fn ended(rule: &RuleToSign) -> RuleInstall {
    held(&RuleToSign {
        rule: AutoDeployRule {
            generation: rule.rule.generation + 1,
            ended: true,
            ..rule.rule.clone()
        },
        ..rule.clone()
    })
}

fn covers(sign: &RuleToSign) -> Vec<&str> {
    (sign.rule.services.iter())
        .map(|service| service.name.as_str())
        .collect()
}

fn greets(sign: &RuleToSign, service: &str) -> String {
    let policy = sign.rule.service(&name(service)).unwrap().policy.clone();
    let arg = policy.unwrap().args["GREETING"].clone();
    let environment = &sign.templates[&name(service)].container.environment;
    assert_eq!(environment["GREETING"].text(), Some(arg.as_str()));
    arg
}

#[test]
fn a_changed_setting_signs_the_covering_rule_again_and_keeps_the_neighbour() {
    let first = shop();
    let [next] = sign(&asked(vec![held(&first)]), &[spec("web", "changed")])
        .try_into()
        .unwrap();
    assert_eq!(next.rule.rule, first.rule.rule);
    assert!(next.rule.generation > first.rule.generation);
    assert_eq!(
        (greets(&next, "web"), greets(&next, "api")),
        ("changed".to_owned(), "new".to_owned())
    );
    assert_eq!(
        next.rule.service(&name("api")),
        first.rule.service(&name("api"))
    );
}

/// `spec` as a Server runs it.
fn runs(spec: &RequestedServiceSpec) -> ResolvedServiceSpec {
    let id = crate::ServiceId::parse("a".repeat(32)).unwrap();
    spec.to_resolved(id, Default::default()).unwrap()
}

/// `spec("web", "new")` with `field` of it set to `to`, by its path.
fn with(field: &str, to: serde_json::Value) -> RequestedServiceSpec {
    let mut web = serde_json::to_value(runs(&spec("web", "new")).to_requested()).unwrap();
    *web.pointer_mut(field.rsplit_once('/').unwrap().0)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .entry(field.rsplit_once('/').unwrap().1)
        .or_insert(json!(null)) = to;
    serde_json::from_value(web).unwrap()
}

/// None of these is in the digest a rule approves a Service by.
#[test]
fn copies_limits_order_placement_and_pull_policy_sign_the_rule_again() {
    let mut asked = asked(vec![held(&shop())]);
    asked.running = vec![runs(&spec("web", "new"))];
    for landing in [
        with("/mode", json!({"mode": "replicated", "replicas": 2})),
        with("/container/resources", json!({"memory_bytes": 67_108_864})),
        with("/update", json!({"order": "stop_first"})),
        with(
            "/placement",
            json!({"constraints": [format!("node.id=={}", machine("1"))]}),
        ),
        with("/container/pull_policy", json!("always")),
    ] {
        let [next] = sign(&asked, std::slice::from_ref(&landing))
            .try_into()
            .unwrap();
        assert_eq!(next.templates[&name("web")], templated(landing));
        let web = (next.summary.services.iter()).find(|service| service.name == name("web"));
        assert_eq!(web.unwrap().changes, ["settings"]);
    }
    // The same copy with the order its Servers picked, as a Patch lands a new image on it.
    assert!(sign(&asked, &[runs(&spec("web", "new")).to_requested()]).is_empty());
}

#[test]
fn a_rule_signed_again_drops_what_was_discarded_and_takes_the_repositorys_name_now() {
    let mut asked = asked(vec![held(&shop())]);
    asked.present = Some(BTreeSet::from([name("web")]));
    asked.repositories = vec![RepositoryName {
        repository_id: SHOP,
        repository: "acme/store".to_owned(),
    }];
    // A CI key deploys a new image, and can't sign a rule.
    assert!(sign(&asked, &[spec("web", "new")]).is_empty());
    let [next] = sign(&asked, &[spec("web", "changed")]).try_into().unwrap();
    assert_eq!((covers(&next), next.rule.ended), (vec!["web"], false));
    let SourceSummary::Github {
        repository,
        renamed_from,
        ..
    } = &next.summary.source
    else {
        panic!("a branch's rule: {:?}", next.summary.source);
    };
    assert_eq!(
        (repository.as_str(), renamed_from.as_deref()),
        ("acme/store", Some("acme/shop"))
    );
    assert_eq!(next.rule.source.github().unwrap().repository, "acme/store");
    // A Server that may still run it didn't say.
    asked.present = None;
    let [next] = sign(&asked, &[spec("web", "changed")]).try_into().unwrap();
    assert_eq!(covers(&next), ["api", "web"]);
}

#[test]
fn a_neighbour_an_older_client_changed_keeps_the_settings_it_runs() {
    let mut asked = asked(vec![held(&shop())]);
    let mut api = serde_json::to_value(spec("api", "older client")).unwrap();
    api["service_id"] = json!("a".repeat(32));
    api["update"] = json!({"order": "start_first"});
    asked.running = vec![serde_json::from_value(api).unwrap()];
    let [next] = sign(&asked, &[spec("web", "changed")]).try_into().unwrap();
    assert_eq!(greets(&next, "api"), "older client");
}

#[test]
fn a_deploy_the_rule_already_approves_or_never_covers_signs_no_rule() {
    let asked = asked(vec![held(&shop())]);
    let mut rebuilt = spec("web", "new");
    rebuilt.container.image = format!("ployz-build/web@sha256:{}", "2".repeat(64));
    for landing in [rebuilt, spec("postgres", "anything")] {
        assert!(sign(&asked, &[landing]).is_empty());
    }
}

#[test]
fn a_server_the_rule_does_not_name_is_added_by_the_next_deploy_it_covers() {
    let mut asked = asked(vec![held(&shop())]);
    asked.machines.push(machine("3"));
    assert!(sign(&asked, &[spec("postgres", "anything")]).is_empty());
    let [next] = sign(&asked, &[spec("web", "new")]).try_into().unwrap();
    assert_eq!(next.rule.machines, asked.machines);
}

#[test]
fn removing_a_service_keeps_the_others_and_removing_the_last_ends_the_rule() {
    let mut asked = asked(vec![held(&shop())]);
    asked.removed = BTreeSet::from([name("web")]);
    let [one] = sign(&asked, &[]).try_into().unwrap();
    assert_eq!((covers(&one), one.rule.ended), (vec!["api"], false));
    asked.removed.insert(name("api"));
    let [none] = sign(&asked, &[]).try_into().unwrap();
    assert_eq!((covers(&none), none.rule.ended), (Vec::new(), true));
}

#[test]
fn a_deploy_never_turns_an_ended_rule_back_on() {
    let first = shop();
    // One Server missed the end and still lists the live generation.
    let off = ended(&first);
    let mut asked = asked(vec![off.clone(), held(&first)]);
    assert!(sign(&asked, &[spec("web", "changed")]).is_empty());

    asked.added = vec![added("docs", "main")];
    let [next] = sign(&asked, &[spec("web", "changed")]).try_into().unwrap();
    assert_eq!(next.rule.rule, first.rule.rule);
    assert!(next.rule.generation > off.rule.open().unwrap().generation);
    assert_eq!((covers(&next), next.rule.ended), (vec!["docs"], false));
}

fn turned_on(service: &str, rule: &RuleToSign) -> TurnedOn {
    TurnedOn {
        service: name(service),
        rule: rule.rule.rule,
    }
}

#[test]
fn turning_a_service_on_again_covers_it_alone_with_the_settings_it_runs() {
    let first = shop();
    let off = ended(&first);
    let mut asked = asked(vec![held(&first), off.clone()]);
    asked.running = vec![
        runs(&spec("web", "changed while off")),
        runs(&spec("web", "older copy")),
        runs(&spec("api", "new")),
    ];
    asked.turned_on = vec![turned_on("web", &first)];
    let [next] = sign(&asked, &[]).try_into().unwrap();
    assert_eq!(next.rule.rule, first.rule.rule);
    assert!(next.rule.generation > off.rule.open().unwrap().generation);
    assert_eq!((covers(&next), next.rule.ended), (vec!["web"], false));
    assert_eq!(greets(&next, "web"), "changed while off");
    let context = |sign: &RuleToSign| {
        let web = sign.rule.service(&name("web")).unwrap();
        web.policy.clone().unwrap().context
    };
    assert_eq!(context(&next), context(&first));
    // Api deployed nothing on push before, so nothing ends for it.
    assert_eq!(next.summary.withdrawn, Vec::<ServiceName>::new());
}

#[test]
fn a_service_no_ended_rule_names_or_a_live_one_covers_cannot_be_turned_on() {
    let first = shop();
    let namespace = namespace();
    let refused = |held, service| {
        let mut asked = asked(held);
        asked.running = vec![runs(&spec(service, "new"))];
        asked.turned_on = vec![turned_on(service, &first)];
        (asked.draft((CLUSTER, &namespace), &[], (at(5_000), PASSKEY))).unwrap_err()
    };
    assert!(matches!(
        refused(vec![held(&first)], "web"),
        RuleDraftError::AlreadyOn(service) if service == name("web")
    ));
    for held in [vec![ended(&first)], Vec::new()] {
        assert!(matches!(
            refused(held, "docs"),
            RuleDraftError::NoBranch(service) if service == name("docs")
        ));
    }
}

/// A Patch lands on specs that name each Volume as the Server does, which the wire can't say.
#[test]
fn a_rule_approves_the_volume_its_service_mounts_by_the_name_every_server_reads() {
    let mut landing = serde_json::to_value(spec("web", "changed")).unwrap();
    landing["volumes"] = json!([{"reference": "data", "source": {
        "kind": "provisioned", "name": "data", "maximum_bytes": 1024,
    }}]);
    landing["mounts"] = json!([{"volume": "data", "target": "/data"}]);
    let mut landing: RequestedServiceSpec = serde_json::from_value(landing).unwrap();
    let declared = landing.clone();
    landing.mount_graph = (landing.mount_graph)
        .scope_to_namespace(&namespace())
        .unwrap();
    assert_ne!(landing, declared);
    let [next] = sign(&asked(vec![held(&shop())]), &[landing])
        .try_into()
        .unwrap();
    let web = &next.templates[&name("web")];
    assert_eq!(web.mount_graph, declared.mount_graph);
}

#[test]
fn an_added_service_joins_its_branchs_rule_or_starts_one() {
    let first = shop();
    let mut asked = asked(vec![held(&first)]);
    asked.seed = RuleId::from_bytes([4; 16]);
    asked.added = vec![
        added("docs", "main"),
        added("beta", "next"),
        added("web", "next"),
    ];
    let signing = sign(&asked, &[]);
    let [main, next] = signing.as_slice() else {
        panic!("one rule per branch: {signing:?}");
    };
    assert_eq!(main.rule.rule, first.rule.rule);
    assert!(main.rule.generation > first.rule.generation);
    assert_eq!(covers(main), ["api", "docs"]);
    let docs = main.rule.service(&name("docs")).unwrap().policy.clone();
    assert_eq!(docs.unwrap().context, "apps/docs");
    assert_ne!(next.rule.rule, first.rule.rule);
    assert_eq!(covers(next), ["beta", "web"]);
}

#[test]
fn one_passkey_answer_signs_the_versions_and_the_rule() {
    let passkey = Authenticator::es256(4);
    let mut rules = asked(vec![held(&shop())]);
    rules.added = vec![added("docs", "main")];
    let draft = PatchVersionsAsked {
        cluster: CLUSTER,
        namespace: namespace(),
        specs: vec![spec("web", "changed")],
        operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: at(5_000),
        expires_at: at(605_000),
        rules: Some(rules),
    }
    .draft()
    .unwrap();
    assert_eq!(draft.steps.len(), 1);
    let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
    let bundle = Signed::unsigned(&plan).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &bundle.challenge(),
        ..HONEST
    });
    let [rule] = draft.rules.as_slice() else {
        panic!("one rule: {:?}", draft.rules);
    };
    let body: AutoDeployRule = serde_json::from_str(&rule.body).unwrap();
    let signed = Signed::proposed(&body, bundle.answered(assertion)).unwrap();
    let admitted = |passkey: &Authenticator| {
        let trusted = trusting(passkey);
        let mut budget = Budget::default();
        let charged = budget.charge(&signed, &trusted).unwrap();
        verify_signature(charged, Some(CLUSTER)).is_ok()
    };
    assert!(admitted(&passkey));
    assert!(!admitted(&Authenticator::es256(5)));
}
