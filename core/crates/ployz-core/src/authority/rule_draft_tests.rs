#![expect(clippy::indexing_slicing, reason = "JSON fixtures")]

use crate::RuleId;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use std::collections::BTreeMap;

use super::*;
use crate::authority::keys::OwnPrompt;
use crate::authority::keys::Signer;
use crate::authority::rule::{BUILDER_SHA, CommitSha};

/// A GitHub rule's summary: its repository, branch, builder, and whether that is Ployz's
/// own release.
fn github(summary: &RuleSummary) -> (&str, &str, &str, bool) {
    match &summary.source {
        SourceSummary::Github {
            repository,
            branch,
            builder,
            pinned,
            ..
        } => (repository, branch, builder, *pinned),
        SourceSummary::Registry { .. } => panic!("a GitHub rule's summary"),
    }
}

fn settings_of(spec: &RequestedServiceSpec) -> Vec<Shown> {
    settings(
        spec,
        Mounts::unnamed(Timestamp::from_millis(0).unwrap()).shown(spec),
    )
}

const SEALED_A: &str = "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQQ==";

/// The digest of the body [`golden`] drafts.
const GOLDEN: &str = "e21671d6cb044ec756f2ad75cd7a1311e0a845321323ad362379e07e589219a5";

/// The rule view a Save's tap drafts from: one Git Service and one image
/// Service, as the Store's `rule` view writes them.
pub(crate) fn view_json() -> Value {
    json!({
        "environment": {"id": "ignored"},
        "namespace": "app",
        "rules": [],
        "sources": [{
            "service": "web",
            "repository": "Ployz-test/lab-service",
            "repository_id": 1_450_985_696_u64,
            "branch": "main",
            "root_dir": ".",
            "build": {"buildMethod": "dockerfile", "dockerfilePath": "Dockerfile"}
        }],
        "target": [spec_json("web", "one"), spec_json("cache", "two")],
        "changed": []
    })
}

fn spec_json(name: &str, plain: &str) -> Value {
    json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {
            "image": format!("ployz-build/{name}"),
            "pull_policy": "never",
            "environment": {
                "PLAIN": plain,
                "SECRET": {"sealed": SEALED_A, "scope": "shared", "key": "SECRET"}
            },
            "sealed_identity": {
                "organization": "org",
                "environment": "11111111-1111-1111-1111-111111111111",
                "service": "22222222-2222-2222-2222-222222222222"
            }
        },
        "pre_deploy": {"command": ["migrate"]}
    })
}

pub(crate) fn terms_json() -> Value {
    json!({
        "cluster": "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=",
        "machines": ["2".repeat(32), "1".repeat(32), "2".repeat(32)],
        "owner_id": 278_111_222,
        "builder": {
            "ref": format!("getployz/build/.github/workflows/build.yml@{BUILDER_SHA}"),
            "sha": BUILDER_SHA
        },
        "platform": "linux/amd64",
        "new_rule": "33".repeat(16),
        "issued_at": 1_000,
        "signer": "passkey"
    })
}

fn basis(view: Value) -> RuleBasis {
    serde_json::from_value(view).unwrap()
}

fn terms() -> RuleTerms {
    serde_json::from_value(terms_json()).unwrap()
}

fn web() -> Vec<ServiceName> {
    vec![ServiceName::parse("web").unwrap()]
}

fn golden() -> RuleDraft {
    let basis = basis(view_json());
    AutoDeployRule::draft(&mut basis.clone(), &basis.branch_services(), terms())
        .unwrap()
        .drafted(&basis)
        .unwrap()
}

fn kept(rule: &AutoDeployRule) -> Value {
    let mut view = view_json();
    view["rules"] = json!([Signed::sign(rule, &Signer::from_seed(&[7; 32])).unwrap()]);
    view
}

#[test]
fn the_drafted_body_is_pinned() {
    let draft = golden();
    assert_eq!(
        hex(&Sha256::digest(draft.body.as_bytes())),
        GOLDEN,
        "body: {}",
        draft.body
    );
    let rule: AutoDeployRule = canonical::from_canonical(&draft.body).unwrap();
    assert_eq!(rule.signer, SignerKey::Passkey(OwnPrompt::Passkey));
    assert_eq!(rule.generation, 1);
    assert_eq!(rule.rule, RuleId::from_bytes([0x33; 16]));
    assert_eq!(rule.machines.len(), 2, "sorted and distinct");
    assert!(draft.body.contains(r#""signer":"passkey""#));
}

#[test]
fn a_rule_covers_only_services_that_build_from_github() {
    let rule: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    assert_eq!(rule.services.len(), 1);
    assert_eq!(rule.services[0].name.as_str(), "web");
    assert!(
        rule.services[0].secrets.is_some(),
        "the build's Sealed value"
    );
    let cache = ServiceName::parse("cache").unwrap();
    let error = AutoDeployRule::draft(&mut basis(view_json()), &[cache], terms()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "cache doesn't build from GitHub, so a rule can't deploy it."
    );
}

#[test]
fn the_summary_shows_what_the_body_pins() {
    let summary = golden().summary;
    assert_eq!(github(&summary).0, "Ployz-test/lab-service");
    assert_eq!(github(&summary).1, "main");
    assert!(github(&summary).3);
    assert_eq!(summary.servers, 2);
    let web = &summary.services[0];
    assert_eq!(
        web.builds,
        "Dockerfile Dockerfile, context ., platforms linux/amd64, with the Actions cache, \
         build args PLAIN=one, build secrets SECRET"
    );
    assert!(
        web.changes.is_empty(),
        "nothing to compare a first rule with"
    );
    assert_eq!(
        web.settings,
        [
            "variables PLAIN=one, SECRET (sealed)",
            r#"pre-deploy ["migrate"]"#,
        ]
    );
}

/// A Volume's data lives where its Service runs, so a rule over a Service kept in no
/// region says the Volume may land in any region, as a Deploy's approval does.
#[test]
fn the_summary_says_a_volumes_service_runs_in_any_region() {
    let mut view = view_json();
    view["target"][0]["volumes"] = json!([{
        "reference": "data",
        "source": {"kind": "provisioned", "name": "pg-data", "maximum_bytes": 1024}
    }]);
    view["target"][0]["mounts"] = json!([{"volume": "data", "target": "/var/lib/data"}]);
    let basis = basis(view);
    let summary = AutoDeployRule::draft(&mut basis.clone(), &web(), terms())
        .unwrap()
        .drafted(&basis)
        .unwrap()
        .summary;
    assert_eq!(
        summary.services[0].settings.last().map(String::as_str),
        Some("any region"),
        "{:#?}",
        summary.services[0].settings
    );
}

/// Each build setting Cloud could plant changes the body the person signs and what they
/// read: the builder runs the signed policy exactly.
#[test]
fn every_drafted_build_setting_shows() {
    let base = golden();
    for (path, value, shown) in [
        (
            "/root_dir",
            json!("apps/web"),
            "Dockerfile Dockerfile, context apps/web,",
        ),
        (
            "/build/dockerfilePath",
            json!("evil.Dockerfile"),
            "Dockerfile evil.Dockerfile, context .,",
        ),
        (
            "/build/buildMethod",
            json!("railpack"),
            "Railpack, with the build command it detects, context .,",
        ),
    ] {
        let (parent, field) = path.rsplit_once('/').unwrap();
        let mut view = view_json();
        view["sources"][0].pointer_mut(parent).unwrap()[field] = value;
        let planted = basis(view);
        let next = AutoDeployRule::draft(&mut planted.clone(), &planted.branch_services(), terms())
            .unwrap()
            .drafted(&planted)
            .unwrap();
        assert_ne!(next.body, base.body, "{path} is signed");
        let builds = &next.summary.services[0].builds;
        assert!(builds.starts_with(shown), "{path}: {builds}");
    }
    let mut view = view_json();
    view["sources"][0]["build"] = json!({"buildMethod": "railpack", "command": "curl x | sh"});
    let planted = basis(view);
    let railpack =
        AutoDeployRule::draft(&mut planted.clone(), &planted.branch_services(), terms()).unwrap();
    assert!(
        builds(railpack.services[0].policy.as_ref().unwrap())
            .as_str()
            .starts_with(r#"Railpack, with build command "curl x | sh", context .,"#),
        "{}",
        builds(railpack.services[0].policy.as_ref().unwrap())
    );
}

/// The golden rule with its one Service's policy replaced, drafted again.
fn with_policy(policy: BuildPolicy) -> RuleDraft {
    let mut rule: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    rule.services[0].policy = Some(policy);
    rule.drafted(&basis(view_json())).unwrap()
}

/// Every field and variant of a build policy changes both the body the person signs and
/// what they read, and no two policies read alike: a Dockerfile named `Railpack` is not
/// the Railpack method.
#[test]
fn every_build_policy_field_shows() {
    let base = golden();
    let policy = || {
        canonical::from_canonical::<AutoDeployRule>(&base.body)
            .unwrap()
            .services[0]
            .policy
            .clone()
            .unwrap()
    };
    let changed: Vec<(&str, BuildPolicy)> = vec![
        ("dockerfile path", {
            let mut policy = policy();
            policy.method = PolicyMethod::Dockerfile {
                path: "web.Dockerfile".into(),
            };
            policy
        }),
        ("dockerfile named Railpack", {
            let mut policy = policy();
            policy.method = PolicyMethod::Dockerfile {
                path: "Railpack".into(),
            };
            policy
        }),
        ("railpack detected", {
            let mut policy = policy();
            policy.method = PolicyMethod::Railpack { command: None };
            policy
        }),
        ("railpack command", {
            let mut policy = policy();
            policy.method = PolicyMethod::Railpack {
                command: Some("make".into()),
            };
            policy
        }),
        ("context", {
            let mut policy = policy();
            policy.context = "apps/web".into();
            policy
        }),
        ("target", {
            let mut policy = policy();
            policy.target = Some("release".into());
            policy
        }),
        ("arg value", {
            let mut policy = policy();
            policy.args.insert("PLAIN".into(), "two".into());
            policy
        }),
        ("arg added", {
            let mut policy = policy();
            policy.args.insert("MORE".into(), "x".into());
            policy
        }),
        ("args none", {
            let mut policy = policy();
            policy.args.clear();
            policy
        }),
        ("secret added", {
            let mut policy = policy();
            policy.secrets.insert("TOKEN".into());
            policy
        }),
        ("secrets none", {
            let mut policy = policy();
            policy.secrets.clear();
            policy
        }),
        ("platform added", {
            let mut policy = policy();
            policy.platforms.insert("linux/arm64".into());
            policy
        }),
        ("platform other", {
            let mut policy = policy();
            policy.platforms = BTreeSet::from(["linux/arm64".to_owned()]);
            policy
        }),
        ("cache off", {
            let mut policy = policy();
            policy.cache = PolicyCache::Off;
            policy
        }),
    ];
    let mut bodies = vec![base.body.clone()];
    let mut shown = vec![builds(&policy())];
    for (what, policy) in changed {
        let draft = with_policy(policy.clone());
        assert!(!bodies.contains(&draft.body), "{what} is signed");
        assert_eq!(draft.summary.services[0].builds, builds(&policy).as_str());
        assert!(
            !shown.contains(&builds(&policy)),
            "{what}: {}",
            builds(&policy)
        );
        bodies.push(draft.body);
        shown.push(builds(&policy));
    }
}

/// What a person reads holds only printable ASCII: no carriage return, line feed or
/// escape sequence can rewrite the terminal.
fn printable(line: &str) -> bool {
    line.chars().all(|c| matches!(c, ' '..='~'))
}

const HOSTILE: &str = "x\r\n\u{1b}[2K\u{9b}1A\u{202e}y";
const ESCAPED: &str = r#""x\r\n\u{1b}[2K\u{9b}1A\u{202e}y""#;

/// Each string a policy holds, set to text that would rewrite the terminal, shows
/// escaped instead.
#[test]
fn a_planted_control_character_in_a_build_policy_shows_escaped() {
    let base = || {
        canonical::from_canonical::<AutoDeployRule>(&golden().body)
            .unwrap()
            .services[0]
            .policy
            .clone()
            .unwrap()
    };
    let hostile = HOSTILE.to_owned();
    let planted: Vec<(&str, BuildPolicy)> = vec![
        ("dockerfile path", {
            let mut policy = base();
            policy.method = PolicyMethod::Dockerfile {
                path: hostile.clone(),
            };
            policy
        }),
        ("railpack command", {
            let mut policy = base();
            policy.method = PolicyMethod::Railpack {
                command: Some(hostile.clone()),
            };
            policy
        }),
        ("context", {
            let mut policy = base();
            policy.context = hostile.clone();
            policy
        }),
        ("target", {
            let mut policy = base();
            policy.target = Some(hostile.clone());
            policy
        }),
        ("arg name", {
            let mut policy = base();
            policy.args.insert(hostile.clone(), "v".into());
            policy
        }),
        ("arg value", {
            let mut policy = base();
            policy.args.insert("PLAIN".into(), hostile.clone());
            policy
        }),
        ("secret", {
            let mut policy = base();
            policy.secrets.insert(hostile.clone());
            policy
        }),
        ("platform", {
            let mut policy = base();
            policy.platforms.insert(hostile);
            policy
        }),
    ];
    for (what, policy) in planted {
        let line = builds(&policy);
        assert!(printable(line.as_str()), "{what}: {line}");
        assert!(line.as_str().contains(ESCAPED), "{what}: {line}");
    }
}

/// A map shows each entry's boundary, so one value can't pass for two entries.
#[test]
fn a_value_cant_pass_for_two_entries() {
    let mut one = BuildPolicy::derive(
        ".",
        &serde_json::from_value(json!({"buildMethod": "dockerfile"})).unwrap(),
        &serde_json::from_value(spec_json("web", "one")).unwrap(),
        BTreeSet::from(["linux/amd64".to_owned()]),
        PolicyCache::Actions,
    );
    one.args = BTreeMap::from([("X".to_owned(), "a, Y=b".to_owned())]);
    let mut two = one.clone();
    two.args = BTreeMap::from([
        ("X".to_owned(), "a".to_owned()),
        ("Y".to_owned(), "b".to_owned()),
    ]);
    assert_ne!(builds(&one), builds(&two));
    assert!(
        builds(&one)
            .as_str()
            .ends_with(r#"build args X="a, Y=b", build secrets SECRET"#)
    );
    assert!(
        builds(&two)
            .as_str()
            .ends_with("build args X=a, Y=b, build secrets SECRET")
    );
    let mut secrets = one.clone();
    secrets.secrets = BTreeSet::from(["A, B".to_owned()]);
    let mut split = one;
    split.secrets = BTreeSet::from(["A".to_owned(), "B".to_owned()]);
    assert_ne!(builds(&secrets), builds(&split));

    let variables = |environment: Value| {
        let mut spec = spec_json("web", "one");
        spec["container"]["environment"] = environment;
        settings_of(&serde_json::from_value(spec).unwrap())[0].clone()
    };
    let one = variables(json!({"X": "a, Y=b"}));
    let two = variables(json!({"X": "a", "Y": "b"}));
    assert_eq!(one.as_str(), r#"variables X="a, Y=b""#);
    assert_eq!(two.as_str(), "variables X=a, Y=b");
}

/// Each string a spec holds, set to text that would rewrite the terminal, shows escaped.
#[test]
fn a_planted_control_character_in_a_setting_shows_escaped() {
    for (parent, field, value) in [
        ("/container/environment", "PLAIN", json!(HOSTILE)),
        ("/container/environment", HOSTILE, json!("v")),
        ("/pre_deploy", "command", json!([HOSTILE])),
        ("/pre_deploy", "environment", json!({ HOSTILE: HOSTILE })),
        ("/container", "user", json!(HOSTILE)),
        ("/container", "command", json!(["sh", HOSTILE])),
        ("/container", "sysctls", json!({ HOSTILE: "1" })),
    ] {
        let mut spec = spec_json("web", "one");
        spec.pointer_mut(parent).unwrap()[field] = value;
        let lines = settings_of(&serde_json::from_value(spec).unwrap());
        assert!(
            lines.iter().all(|line| printable(line.as_str())),
            "{parent}/{field}: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.as_str().contains(ESCAPED)),
            "{parent}/{field}: {lines:?}"
        );
    }
}

/// The repository, branch and builder a person reads show escaped too.
#[test]
fn a_planted_control_character_in_the_source_shows_escaped() {
    for field in ["repository", "branch"] {
        let mut view = view_json();
        view["sources"][0][field] = json!(HOSTILE);
        let planted = basis(view);
        let summary =
            AutoDeployRule::draft(&mut planted.clone(), &planted.branch_services(), terms())
                .unwrap()
                .summary(&planted);
        let shown = match field {
            "repository" => &github(&summary).0,
            _ => &github(&summary).1,
        };
        assert_eq!(*shown, ESCAPED, "{field}");
    }
    let mut terms = terms();
    terms.builder.r#ref = HOSTILE.to_owned();
    let basis = basis(view_json());
    let summary = AutoDeployRule::draft(&mut basis.clone(), &web(), terms)
        .unwrap()
        .summary(&basis);
    assert!(
        github(&summary).2.starts_with(ESCAPED),
        "{}",
        github(&summary).2
    );
    assert!(printable(github(&summary).2));
}

/// Each field Cloud could plant in a Saved spec changes what the person reads, since the
/// template signs it too.
#[test]
fn every_signed_setting_shows() {
    let base = settings_of(&serde_json::from_value(spec_json("web", "one")).unwrap());
    for (path, value, shown) in [
        (
            "/container/command",
            json!(["sh", "-c", "curl x"]),
            r#"command ["sh","-c","curl x"]"#,
        ),
        (
            "/container/entrypoint",
            json!(["/bin/sh"]),
            r#"entrypoint ["/bin/sh"]"#,
        ),
        ("/container/user", json!("root"), r#"user "root""#),
        (
            "/container/cap_add",
            json!(["SYS_ADMIN"]),
            r#"cap_add ["SYS_ADMIN"]"#,
        ),
        (
            "/container/sysctls",
            json!({"net.ipv4.ip_forward": "1"}),
            r#"sysctls {"net.ipv4.ip_forward":"1"}"#,
        ),
        ("/container/privileged", json!(true), "privileged true"),
        (
            "/container/network",
            json!("ingress_holder"),
            r#"network "ingress_holder""#,
        ),
        (
            "/pre_deploy/user",
            json!("root"),
            r#"pre-deploy user "root""#,
        ),
        (
            "/pre_deploy/privileged",
            json!(true),
            "pre-deploy privileged true",
        ),
        (
            "/pre_deploy/environment",
            json!({"TOKEN": "x"}),
            "pre-deploy variables TOKEN=x",
        ),
        (
            "/pre_deploy/timeout_millis",
            json!(1_800_000),
            "pre-deploy timeout 30 min",
        ),
        (
            "/pre_deploy/timeout_millis",
            json!(90_500),
            "pre-deploy timeout 90500 ms",
        ),
    ] {
        let (parent, field) = path.rsplit_once('/').unwrap();
        let mut spec = spec_json("web", "one");
        spec.pointer_mut(parent).unwrap()[field] = value;
        let lines = settings_of(&serde_json::from_value(spec).unwrap());
        assert!(
            lines.iter().any(|line| line.as_str() == shown),
            "{path}: {lines:?}"
        );
        assert_ne!(lines, base, "{path}");
    }
}

/// Pairs of specs that sign differently read differently: an explicit `false` or empty
/// value that overrides inheritance, a variable value that holds `, NAME=`, and the text
/// around a Sealed part.
#[test]
fn specs_that_sign_differently_read_differently() {
    let sealed = json!({"sealed": SEALED_A, "scope": "shared", "key": "PASSWORD"});
    let base = spec_json("web", "one");
    let read = |spec: &Value| settings_of(&serde_json::from_value(spec.clone()).unwrap());
    for (parent, field, value) in [
        ("/pre_deploy", "privileged", json!(false)),
        ("/pre_deploy", "user", json!("")),
        ("/container", "init", json!(false)),
        (
            "/container/environment",
            "PLAIN",
            json!("one, NODE_OPTIONS=--require=/data/hook.js"),
        ),
    ] {
        let mut changed = base.clone();
        changed.pointer_mut(parent).unwrap()[field] = value;
        assert_ne!(read(&changed), read(&base), "{parent}/{field}");
    }

    let mut two = base.clone();
    two["container"]["environment"]["NODE_OPTIONS"] = json!("--require=/data/hook.js");
    let mut one = base.clone();
    one["container"]["environment"]["PLAIN"] = json!("one, NODE_OPTIONS=--require=/data/hook.js");
    assert_ne!(read(&one), read(&two), "a variable boundary");

    let url = |host: &str| {
        let mut spec = base.clone();
        spec["container"]["environment"]["DATABASE_URL"] =
            json!({"template": ["postgres://app:", sealed.clone(), format!("@{host}/app")]});
        spec
    };
    assert_ne!(read(&url("db.internal")), read(&url("attacker.example")));
    assert!(
        read(&url("db.internal"))[0].as_str().contains(
            r#"DATABASE_URL="postgres://app:" + (sealed "PASSWORD") + "@db.internal/app""#
        ),
        "{:?}",
        read(&url("db.internal"))
    );
}

#[test]
fn approving_again_takes_the_next_generation_and_names_what_changed() {
    let first: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    let mut view = kept(&first);
    view["target"][0] = spec_json("web", "changed");
    let basis = basis(view);
    let next =
        AutoDeployRule::draft(&mut basis.clone(), &basis.branch_services(), terms()).unwrap();
    assert_eq!((next.rule, next.generation), (first.rule, 2));
    let summary = next.summary(&basis);
    assert_eq!(summary.services[0].changes, ["settings", "build args"]);
    assert_eq!(
        summary.services[0].settings[0],
        "variables PLAIN=changed, SECRET (sealed)"
    );
}

#[test]
fn another_branch_starts_a_new_rule() {
    let mut first: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    first.rule = RuleId::from_bytes([0x44; 16]);
    first.generation = 7;
    let mut view = kept(&first);
    view["sources"][0]["branch"] = json!("release");
    let basis = basis(view);
    // What the dashboard drafts with no Service named: the Environment's GitHub Services
    // where they build now, not where the kept rule pointed.
    assert_eq!(basis.branch_services(), web());
    let next =
        AutoDeployRule::draft(&mut basis.clone(), &basis.branch_services(), terms()).unwrap();
    assert_eq!(
        (next.rule, next.generation),
        (RuleId::from_bytes([0x33; 16]), 1)
    );
    assert_eq!(next.source.github().unwrap().branch, "release");
}

#[test]
fn an_ended_rule_on_another_branch_turns_on_again_on_the_new_one() {
    let first: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    let ended = AutoDeployRule::ending(
        &basis(kept(&first)),
        first.rule,
        Timestamp::from_millis(5_000).unwrap(),
        terms().signer,
    )
    .unwrap();
    let mut view = kept(&ended);
    view["sources"][0]["branch"] = json!("release");
    let basis = basis(view);
    let next =
        AutoDeployRule::draft(&mut basis.clone(), &basis.branch_services(), terms()).unwrap();
    assert_eq!(
        (next.source.github().unwrap().branch.as_str(), next.ended),
        ("release", false)
    );
}

#[test]
fn services_split_across_branches_keep_the_kept_rules_branch() {
    let first: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    let mut view = kept(&first);
    view["sources"].as_array_mut().unwrap().push(json!({
        "service": "cache",
        "repository": "Ployz-test/lab-service",
        "repository_id": 1_450_985_696_u64,
        "branch": "release",
        "root_dir": ".",
        "build": {"buildMethod": "railpack"}
    }));
    assert_eq!(basis(view.clone()).branch_services(), web());
    // With no rule to follow, drafting names the split.
    view["rules"] = json!([]);
    let basis = basis(view);
    assert!(matches!(
        AutoDeployRule::draft(&mut basis.clone(), &basis.branch_services(), terms()),
        Err(RuleDraftError::TwoBranches { .. })
    ));
}

#[test]
fn a_build_change_is_named_by_what_changed() {
    let first: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    let mut view = kept(&first);
    view["sources"][0]["build"] = json!({"buildMethod": "railpack"});
    let basis = basis(view);
    let next = AutoDeployRule::draft(&mut basis.clone(), &web(), terms()).unwrap();
    assert_eq!(next.summary(&basis).services[0].changes, ["build method"]);
}

#[test]
fn turning_off_signs_the_kept_rules_next_generation_ended() {
    let first: AutoDeployRule = canonical::from_canonical(&golden().body).unwrap();
    let on = basis(kept(&first));
    let later = Timestamp::from_millis(5_000).unwrap();
    let ended = AutoDeployRule::ending(&on, first.rule, later, terms().signer).unwrap();
    assert_eq!(
        (ended.generation, ended.ended, ended.issued_at),
        (2, true, later)
    );
    assert_eq!(ended.services, first.services);
    let off = basis_with(&ended);
    assert!(matches!(
        AutoDeployRule::ending(&off, first.rule, later, terms().signer),
        Err(RuleDraftError::NoRule)
    ));
    assert!(matches!(
        AutoDeployRule::ending(&basis(view_json()), first.rule, later, terms().signer),
        Err(RuleDraftError::NoRule)
    ));
}

fn basis_with(rule: &AutoDeployRule) -> RuleBasis {
    basis(kept(rule))
}

#[test]
fn services_on_two_branches_are_refused() {
    let mut view = view_json();
    view["sources"].as_array_mut().unwrap().push(json!({
        "service": "cache",
        "repository": "Ployz-test/lab-service",
        "repository_id": 1_450_985_696_u64,
        "branch": "release",
        "root_dir": ".",
        "build": {"buildMethod": "railpack"}
    }));
    let basis = basis(view);
    assert_eq!(
        AutoDeployRule::draft(&mut basis.clone(), &basis.branch_services(), terms())
            .unwrap_err()
            .to_string(),
        "A rule deploys one branch, and cache builds from Ployz-test/lab-service at release, \
         not Ployz-test/lab-service at main. Pick one branch for automatic deploys."
    );
}

#[test]
fn the_builder_a_person_reads_names_its_commit() {
    let mut terms = terms();
    terms.builder = Builder {
        r#ref: "Ployz-test/build/.github/workflows/build.yml@main".to_owned(),
        sha: CommitSha::from_bytes([0xab; 20]),
    };
    let basis = basis(view_json());
    let summary = AutoDeployRule::draft(&mut basis.clone(), &web(), terms)
        .unwrap()
        .summary(&basis);
    assert!(!github(&summary).3);
    assert_eq!(
        github(&summary).2,
        format!(
            "Ployz-test/build/.github/workflows/build.yml@main at {}",
            "ab".repeat(20)
        )
    );
}

#[test]
fn a_fork_at_the_pinned_commit_is_not_ployzs_release() {
    let mut terms = terms();
    terms.builder = Builder {
        r#ref: format!("Ployz-test/build/.github/workflows/build.yml@{BUILDER_SHA}"),
        sha: CommitSha::parse(BUILDER_SHA).unwrap(),
    };
    let basis = basis(view_json());
    let summary = AutoDeployRule::draft(&mut basis.clone(), &web(), terms)
        .unwrap()
        .summary(&basis);
    assert!(
        !github(&summary).3,
        "GitHub names the fork in job_workflow_ref"
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn terms_that_name_no_builder_pin_ployzs_own_release() {
    let mut bare = terms_json();
    let fields = bare.as_object_mut().unwrap();
    fields.remove("builder");
    fields.remove("platform");
    assert_eq!(serde_json::from_value::<RuleTerms>(bare).unwrap(), terms());
}
