#![expect(clippy::indexing_slicing, reason = "JSON fixtures")]

use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};

use ployz_core::{
    DeployLeaseAcquired, DeployLeaseReleased, DeployLeaseRenewed, EnvValue, GithubToken, Namespace,
    RuleInstall, SealedScope, ServiceName,
    authority::{
        BuildClaim, BuildStage, BuiltImageDigest, CommitSha, GithubClaims, Signed, Signer,
        rule::template,
    },
};
use serde_json::{Value, json};

use super::super::{
    rule_deploy::{Registry, RuleDeployRefusal},
    rule_grant::tests::{
        BUILDER_SHA, COMMIT, Fixture, claim_for, claims, commit, fixture, github, holder, now,
        recipient, rule_for,
    },
};
use super::*;
use crate::{
    github::{
        head::HeadError,
        oidc::TokenRefusal,
        test_support::{TEST_KID, signed_by_test_signer},
    },
    machine::waypost::setting::MAX_RULE_BYTES,
};

const IMAGE: &str = "4444444444444444444444444444444444444444444444444444444444444444";

/// GitHub as the fixture tokens expect it, counting branch head reads. A private
/// repository's head reads only with a reader.
struct Counted {
    github: crate::machine::local_machine::rule_grant::FixedGithub,
    private: bool,
    heads: AtomicUsize,
}

fn counted(head: CommitSha) -> Counted {
    Counted {
        github: github(head),
        private: false,
        heads: AtomicUsize::new(0),
    }
}

impl Github for Counted {
    async fn verify(&self, token: &str, now: Timestamp) -> Result<GithubClaims, TokenRefusal> {
        self.github.verify(token, now).await
    }

    async fn claims(
        &self,
        rule: &AutoDeployRule,
        token: &str,
        authority: &CommitAuthority,
        now: Timestamp,
    ) -> Result<GithubClaims, ProofRefusal> {
        self.github.claims(rule, token, authority, now).await
    }

    async fn head(
        &self,
        repository_id: u64,
        branch: &str,
        reader: Option<&GithubToken>,
    ) -> Result<CommitSha, HeadError> {
        self.heads.fetch_add(1, Ordering::SeqCst);
        if self.private && reader.is_none() {
            return Err(HeadError::Unreadable {
                branch: branch.to_owned(),
            });
        }
        self.github.head(repository_id, branch, reader).await
    }
}

struct NoRegistry;

impl Registry for NoRegistry {
    async fn pull(
        &self,
        pin: &ployz_core::authority::RegistryPin,
        _login: Option<&ployz_core::SealedLogin>,
    ) -> Result<ployz_core::ImageDigest, Error> {
        panic!("a GitHub rule pulled {}", pin.reference())
    }
}

fn web() -> ServiceName {
    ServiceName::parse("web").unwrap()
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

impl Fixture {
    fn sealed(&self, value: &str) -> Value {
        serde_json::to_value(EnvValue::Sealed(self.sealing.seal(
            "DB",
            SealedScope::Shared,
            value,
        )))
        .unwrap()
    }

    /// The spec the rule approves, with one Sealed value.
    fn runner_spec(&self, db: &Value) -> Value {
        json!({
            "name": "web",
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {
                "image": format!("ployz-build/web@sha256:{IMAGE}"),
                "pull_policy": "missing",
                "environment": {"PLAIN": "one", "DB": db}
            },
            "pre_deploy": {"command": ["migrate"]}
        })
    }

    /// The fixture rule approving `spec`, and the rule and specs a check-in installs.
    fn runner_rule(&self, spec: &Value) -> (AutoDeployRule, RuleInstall) {
        let mut rule = rule_for(
            self.cluster,
            self.machine.record().id(),
            &self.signer,
            &self.record,
        );
        let requested = requested(spec);
        rule.services[0].template = template(&requested, &app()).unwrap();
        let install = RuleInstall {
            rule: Signed::sign(&rule, &self.signer).unwrap(),
            templates: BTreeMap::from([(web(), requested)]),
        };
        (rule, install)
    }

    fn runner_built(&self, rule: &AutoDeployRule) -> BuildClaim {
        BuildClaim {
            stage: BuildStage::Built {
                image: BuiltImageDigest::parse(&format!("sha256:{IMAGE}")).unwrap(),
                attest: self
                    .machine
                    .held_attest(self.machine.record().phase())
                    .unwrap(),
            },
            ..claim_for(self.cluster, rule)
        }
    }

    async fn check_in(
        &self,
        request: &RuleCheckIn,
        github: &Counted,
    ) -> Result<RuleCheckedIn, Error> {
        self.machine.rule_check_in(request, github, now()).await
    }

    async fn runner_deploy(
        &self,
        request: &RuleRunnerDeploy,
        kind: ContainerKind,
        github: &Counted,
    ) -> Result<Option<ployz_core::authority::VerifiedBuild>, Error> {
        let proof = self.machine.rule_runner_proof(request, kind)?;
        self.machine
            .admit_rule_deploy(
                &request.want,
                &proof,
                (github, &NoRegistry),
                now(),
                &mut Budget::default(),
                Admit::Record,
            )
            .await
            .map(|admitted| admitted.verified)
    }
}

/// A lease no Server granted: checks that refuse before the fence never read it.
fn unheld_lease() -> ployz_core::DeployLease {
    ployz_core::DeployLease {
        environment: Namespace::parse("app").unwrap(),
        lease_id: ployz_core::DeployLeaseId::parse("0".repeat(32)).unwrap(),
    }
}

fn requested(spec: &Value) -> ployz_core::RequestedServiceSpec {
    serde_json::from_value(spec.clone()).unwrap()
}

fn want(kind: &str, spec: &Value) -> ContainerWant {
    let resolved = requested(spec)
        .to_resolved(
            ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
            ployz_core::ResolvedUpdateConfig::default(),
        )
        .unwrap();
    serde_json::from_value(
        json!({"state":"running", "rotation":"pending", "container":{"new":{
        "slot":{"namespace":"app", "service":"web", "kind":kind, "creation_key":"k1"},
        "resolved_spec":resolved, "gen":1}}}),
    )
    .unwrap()
}

/// A token of the fixture's push run to `main` at [`COMMIT`], with `aud`, spent as `jti`.
fn token(aud: &str, jti: &str, change: impl FnOnce(&mut Value)) -> GithubToken {
    let mut claims = claims();
    claims["aud"] = json!(aud);
    claims["jti"] = json!(jti);
    claims["event_name"] = json!("push");
    claims["workflow_ref"] =
        json!("Ployz-test/lab-service/.github/workflows/ployz-build.yml@refs/heads/main");
    claims["job_workflow_ref"] = json!(format!(
        "Ployz-test/build/.github/workflows/build.yml@{BUILDER_SHA}"
    ));
    claims["job_workflow_sha"] = json!(BUILDER_SHA);
    claims["sha"] = json!(COMMIT);
    change(&mut claims);
    GithubToken::new(signed_by_test_signer(TEST_KID, &claims))
}

fn on_branch(branch: &str) -> impl FnOnce(&mut Value) {
    let branch = branch.to_owned();
    move |claims| {
        claims["ref"] = json!(format!("refs/heads/{branch}"));
        claims["workflow_ref"] = json!(format!(
            "Ployz-test/lab-service/.github/workflows/ployz-build.yml@refs/heads/{branch}"
        ));
    }
}

fn check_in_with(token: GithubToken, install: Option<RuleInstall>) -> RuleCheckIn {
    RuleCheckIn {
        token,
        reader: None,
        install: install.map(Box::new),
    }
}

fn stale() -> CommitSha {
    CommitSha::parse(&"e".repeat(40)).unwrap()
}

/// What refused a request, short enough to table.
fn why<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(
            Error::RuleDeployRefused(RuleDeployRefusal::Rule(AuthorityRefusal::Mismatch { field }))
            | Error::RuleGrantRefused(AuthorityRefusal::Mismatch { field }),
        ) => format!("{field:?}"),
        Err(
            Error::RuleDeployRefused(RuleDeployRefusal::Proof(ProofRefusal::Claim(
                AuthorityRefusal::Mismatch { field },
            )))
            | Error::RuleProofRefused(ProofRefusal::Claim(AuthorityRefusal::Mismatch { field })),
        ) => format!("claim {field:?}"),
        Err(
            Error::RuleDeployRefused(RuleDeployRefusal::Proof(ProofRefusal::Token(_)))
            | Error::RuleProofRefused(ProofRefusal::Token(_)),
        ) => "token".to_owned(),
        Err(Error::RuleGrantRefused(AuthorityRefusal::ProofReplayed)) => "replayed".to_owned(),
        Err(Error::RuleHeadUnread(_) | Error::RuleDeployRefused(RuleDeployRefusal::Head(_))) => {
            "head unread".to_owned()
        }
        Err(Error::RuleRunnerRefused(RuleRunnerRefusal::Install(RuleRefusal::TooLarge(_)))) => {
            "too large".to_owned()
        }
        Err(Error::RuleRunnerRefused(refusal)) => format!("runner {refusal:?}"),
        other => panic!("not a rule refusal: {other:?}"),
    }
}

#[tokio::test]
async fn a_checked_in_runner_learns_the_rule_and_where_its_servers_are() {
    let fixture = fixture().await;
    let spec = fixture.runner_spec(&fixture.sealed("db-secret"));
    let (rule, install) = fixture.runner_rule(&spec);
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    let github = counted(commit());

    let checked = fixture
        .check_in(
            &check_in_with(token(&aud, "first", |_| {}), Some(install.clone())),
            &github,
        )
        .await
        .unwrap();

    assert_eq!(checked.cluster, fixture.cluster);
    assert_eq!(checked.rules.len(), 1);
    assert_eq!(checked.rules[0].rule, install.rule);
    assert_eq!(checked.rules[0].templates, install.templates);
    let machine = &checked.rules[0].machines[0];
    assert_eq!(machine.id, fixture.machine.record().id());
    assert_eq!(
        machine.addresses,
        vec![std::net::SocketAddr::new(
            "192.0.2.1".parse().unwrap(),
            MANAGEMENT_PORT
        )]
    );
    // Held now, so the next check-in names nothing but its token.
    let again = fixture
        .check_in(&check_in_with(token(&aud, "second", |_| {}), None), &github)
        .await
        .unwrap();
    assert_eq!(again.rules[0].rule.body, install.rule.body);
    assert_eq!(
        fixture
            .machine
            .record()
            .held_rule(rule.rule)
            .unwrap()
            .unwrap()
            .templates,
        install.templates
    );
}

#[tokio::test]
async fn a_check_in_is_refused_before_github_is_asked_for_anything_it_need_not_be() {
    let fixture = fixture().await;
    let (_, install) = fixture.runner_rule(&fixture.runner_spec(&fixture.sealed("db")));
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    // Nothing held or brought: no token can matter, so not even its keys are fetched.
    let unverifiable = Counted {
        github: crate::machine::local_machine::rule_grant::FixedGithub {
            keys: crate::github::oidc::KeySet::default(),
            ..github(commit())
        },
        private: false,
        heads: AtomicUsize::new(0),
    };
    assert_eq!(
        why(fixture
            .check_in(
                &check_in_with(token(&aud, "nothing", |_| {}), None),
                &unverifiable
            )
            .await),
        "runner NoRule"
    );
    // A rule no trusted key signed is refused offline too, before any key is fetched.
    let (mut stranger, theirs) = fixture.runner_rule(&fixture.runner_spec(&fixture.sealed("db")));
    let signer = Signer::from_seed(&[9; 32]);
    stranger.signer = ployz_core::authority::SignerKey::Device(signer.public().into());
    let forged = RuleInstall {
        rule: Signed::sign(&stranger, &signer).unwrap(),
        ..theirs
    };
    assert!(matches!(
        fixture
            .check_in(
                &check_in_with(token(&aud, "stranger", |_| {}), Some(forged)),
                &unverifiable,
            )
            .await,
        Err(Error::RuleGrantRefused(_))
    ));
    // So is a rule that has ended, or that deploys to other Servers.
    for (change, refusal) in [
        (
            (|rule: &mut AutoDeployRule| rule.ended = true) as fn(&mut AutoDeployRule),
            "runner InstallEnded",
        ),
        (
            |rule: &mut AutoDeployRule| {
                rule.machines = vec![ployz_core::MachineId::parse("f".repeat(32)).unwrap()];
            },
            "runner InstallElsewhere",
        ),
    ] {
        let (mut brought, theirs) =
            fixture.runner_rule(&fixture.runner_spec(&fixture.sealed("db")));
        change(&mut brought);
        let install = RuleInstall {
            rule: Signed::sign(&brought, &fixture.signer).unwrap(),
            ..theirs
        };
        assert_eq!(
            why(fixture
                .check_in(
                    &check_in_with(token(&aud, refusal, |_| {}), Some(install)),
                    &unverifiable,
                )
                .await),
            refusal
        );
    }
    fixture
        .check_in(
            &check_in_with(token(&aud, "install", |_| {}), Some(install)),
            &counted(commit()),
        )
        .await
        .unwrap();
    let forged = {
        let token = token(&aud, "forged", |_| {});
        let (head, _) = token.as_str().rsplit_once('.').unwrap();
        GithubToken::new(format!("{head}.AAAA"))
    };
    let cases = [
        (
            "another Cluster's token",
            token("ployz-rule:00", "other", |_| {}),
            "runner Audience",
        ),
        ("a token GitHub did not sign", forged, "token"),
        (
            "a run on another branch",
            token(&aud, "dev", on_branch("dev")),
            "claim ClaimRef",
        ),
    ];
    for (case, token, refusal) in cases {
        let github = counted(commit());
        let result = fixture.check_in(&check_in_with(token, None), &github).await;
        assert_eq!(why(result), refusal, "{case}");
        assert_eq!(github.heads.load(Ordering::SeqCst), 0, "{case} read GitHub");
    }
}

#[tokio::test]
async fn a_check_in_needs_the_branch_head_and_a_fresh_token() {
    let fixture = fixture().await;
    let (_, install) = fixture.runner_rule(&fixture.runner_spec(&fixture.sealed("db")));
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    let first = check_in_with(token(&aud, "once", |_| {}), Some(install));
    let private = Counted {
        private: true,
        ..counted(commit())
    };
    assert_eq!(
        why(fixture.check_in(&first, &private).await),
        "head unread",
        "a private repository without a reader"
    );
    assert_eq!(
        why(fixture.check_in(&first, &counted(stale())).await),
        "Commit",
        "a commit that is no longer the head"
    );
    assert_eq!(
        fixture.machine.record().held_rules(),
        Vec::new(),
        "a refused check-in holds the rule it brought"
    );
    let read = RuleCheckIn {
        reader: Some(GithubToken::new("ghs_reader".to_owned())),
        ..first.clone()
    };
    fixture.check_in(&read, &private).await.unwrap();
    assert_eq!(
        why(fixture.check_in(&read, &private).await),
        "runner Replayed",
        "a check-in token used twice"
    );
}

#[tokio::test]
async fn a_rule_whose_specs_outgrow_their_share_is_not_held() {
    let fixture = fixture().await;
    let big = json!("x".repeat(MAX_RULE_BYTES));
    let mut spec = fixture.runner_spec(&fixture.sealed("db"));
    spec["container"]["environment"]["BIG"] = big;
    let (rule, install) = fixture.runner_rule(&spec);
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    let result = fixture
        .check_in(
            &check_in_with(token(&aud, "big", |_| {}), Some(install)),
            &counted(commit()),
        )
        .await;
    assert_eq!(why(result), "too large");
    assert_eq!(fixture.machine.record().held_rule(rule.rule), Ok(None));

    let mut fits = fixture.runner_spec(&fixture.sealed("db"));
    let (_, small) = fixture.runner_rule(&fits);
    let room = MAX_RULE_BYTES - serde_json::to_vec(&small).unwrap().len() - 512;
    fits["container"]["environment"]["BIG"] = json!("x".repeat(room));
    let (rule, install) = fixture.runner_rule(&fits);
    fixture
        .check_in(
            &check_in_with(token(&aud, "fits", |_| {}), Some(install)),
            &counted(commit()),
        )
        .await
        .unwrap();
    assert!(
        fixture
            .machine
            .record()
            .held_rule(rule.rule)
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn an_older_or_untrusted_rule_is_not_held() {
    let fixture = fixture().await;
    let spec = fixture.runner_spec(&fixture.sealed("db"));
    let (mut rule, install) = fixture.runner_rule(&spec);
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    fixture
        .check_in(
            &check_in_with(token(&aud, "newer", |_| {}), Some(install.clone())),
            &counted(commit()),
        )
        .await
        .unwrap();
    rule.generation -= 1;
    let older = RuleInstall {
        rule: Signed::sign(&rule, &fixture.signer).unwrap(),
        ..install.clone()
    };
    assert_eq!(
        why(fixture
            .check_in(
                &check_in_with(token(&aud, "older", |_| {}), Some(older)),
                &counted(commit()),
            )
            .await),
        "runner Install(Older { held: 3, offered: 2 })"
    );
    rule.generation += 2;
    let stranger = RuleInstall {
        rule: Signed::sign(&rule, &Signer::from_seed(&[9; 32])).unwrap(),
        ..install.clone()
    };
    assert!(matches!(
        fixture
            .check_in(
                &check_in_with(token(&aud, "stranger", |_| {}), Some(stranger)),
                &counted(commit()),
            )
            .await,
        Err(Error::RuleGrantRefused(_))
    ));
    // Once the first signer is removed its rule stops counting, and a newer one by
    // another trusted Device replaces it.
    let successor = Signer::from_seed(&[8; 32]);
    let (added, removed) = (
        ployz_core::DeviceKey::from(successor.public()),
        ployz_core::DeviceKey::from(fixture.signer.public()),
    );
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store.approve_device(added).unwrap();
            store
                .remove_key(
                    &crate::machine::KeyChangeHeld::for_test(),
                    ployz_core::authority::KeyRef::Signing { key: removed },
                )
                .unwrap();
        })
        .await
        .unwrap();
    rule.signer = ployz_core::authority::SignerKey::Device(successor.public().into());
    let newer = RuleInstall {
        rule: Signed::sign(&rule, &successor).unwrap(),
        ..install
    };
    fixture
        .check_in(
            &check_in_with(token(&aud, "successor", |_| {}), Some(newer.clone())),
            &counted(commit()),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .machine
            .record()
            .held_rule(rule.rule)
            .unwrap()
            .unwrap()
            .signed,
        newer.rule
    );
}

#[tokio::test]
async fn a_runner_deploys_only_what_the_held_rule_approves() {
    let fixture = fixture().await;
    let db = fixture.sealed("db-secret");
    let spec = fixture.runner_spec(&db);
    let (rule, install) = fixture.runner_rule(&spec);
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    fixture
        .check_in(
            &check_in_with(token(&aud, "check-in", |_| {}), Some(install)),
            &counted(commit()),
        )
        .await
        .unwrap();
    let built = fixture.runner_built(&rule);
    let built_aud = built.audience().unwrap();
    let request = |token: GithubToken, spec: &Value, kind: &str| RuleRunnerDeploy {
        built: RuleBuilt {
            rule: rule.rule,
            token,
            claim: built.clone(),
            reader: None,
        },
        deploy_lease: unheld_lease(),
        want: want(kind, spec),
    };
    let valid = request(
        token(&built_aud, "built", |_| {}),
        &spec,
        "service_container",
    );

    // One token of the build admits it as often as each Server asks.
    for _ in 0..2 {
        let verified = fixture
            .runner_deploy(&valid, ContainerKind::ServiceContainer, &counted(commit()))
            .await
            .unwrap();
        assert!(
            verified.is_some(),
            "an online check issues a verified build"
        );
    }

    let mut extra = spec.clone();
    extra["container"]["environment"]["EXTRA"] = json!("injected");
    let mut command = spec.clone();
    command["pre_deploy"]["command"] = json!(["sh", "-c", "curl evil"]);
    let mut swapped = spec.clone();
    swapped["container"]["environment"]["DB"] = fixture.sealed("attacker");
    let mut image = spec.clone();
    image["container"]["image"] = json!(format!("ployz-build/web@sha256:{}", "5".repeat(64)));
    let built_token = || token(&built_aud, "built", |_| {});
    let cases: [(&str, RuleRunnerDeploy, ContainerKind, CommitSha, &str); 9] = [
        (
            "an extra env var",
            request(built_token(), &extra, "service_container"),
            ContainerKind::ServiceContainer,
            commit(),
            "Payload",
        ),
        (
            "a changed command",
            request(built_token(), &command, "service_container"),
            ContainerKind::ServiceContainer,
            commit(),
            "Payload",
        ),
        (
            "a swapped Sealed value",
            request(built_token(), &swapped, "service_container"),
            ContainerKind::ServiceContainer,
            commit(),
            "Payload",
        ),
        (
            "an image the build didn't make",
            request(built_token(), &image, "service_container"),
            ContainerKind::ServiceContainer,
            commit(),
            "Image",
        ),
        (
            "a check-in token",
            request(
                token(&aud, "check-in-2", |_| {}),
                &spec,
                "service_container",
            ),
            ContainerKind::ServiceContainer,
            commit(),
            "Audience",
        ),
        (
            "a run on another branch",
            request(
                token(&built_aud, "dev", on_branch("dev")),
                &spec,
                "service_container",
            ),
            ContainerKind::ServiceContainer,
            commit(),
            "claim ClaimRef",
        ),
        (
            "a commit that is no longer the head",
            valid.clone(),
            ContainerKind::ServiceContainer,
            stale(),
            "Commit",
        ),
        (
            "a hook sent as a deploy",
            request(built_token(), &spec, "pre_deploy_hook"),
            ContainerKind::ServiceContainer,
            commit(),
            "runner Kind",
        ),
        (
            "a rule no Server holds",
            RuleRunnerDeploy {
                built: RuleBuilt {
                    rule: ployz_core::RuleId::from_bytes([0x22; 16]),
                    ..valid.built.clone()
                },
                ..valid.clone()
            },
            ContainerKind::ServiceContainer,
            commit(),
            "runner UnknownRule(RuleId(22222222222222222222222222222222))",
        ),
    ];
    for (case, request, kind, head, refusal) in cases {
        let result = fixture.runner_deploy(&request, kind, &counted(head)).await;
        assert_eq!(why(result), refusal, "{case}");
    }

    let hook = request(built_token(), &spec, "pre_deploy_hook");
    fixture
        .runner_deploy(&hook, ContainerKind::PreDeployHook, &counted(commit()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_grant_is_only_for_a_run_of_the_rules_own_repository() {
    let fixture = fixture().await;
    let (rule, install) = fixture.runner_rule(&fixture.runner_spec(&fixture.sealed("db")));
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    fixture
        .check_in(
            &check_in_with(token(&aud, "check-in", |_| {}), Some(install)),
            &counted(commit()),
        )
        .await
        .unwrap();
    let grant_aud = claim_for(fixture.cluster, &rule).audience().unwrap();
    let request = |token: GithubToken| RuleRunnerGrant {
        rule: rule.rule,
        token,
        service: web(),
        commit: commit(),
        authority: CommitAuthority::Head,
        recipient: recipient(),
        holder: holder(),
        repository: ployz_core::BuildGrantRepository::parse("ployz-build/web").unwrap(),
        sealed: Some(fixture.record.clone()),
        reader: None,
    };
    let github = counted(commit());
    // Another repository's run, even one naming this rule's build in its audience.
    let other = request(token(&grant_aud, "other-repo", |claims| {
        claims["repository_id"] = json!("777");
        claims["repository"] = json!("Ployz-test/other");
    }));
    assert_eq!(
        why(fixture
            .machine
            .rule_runner_grant(&other, &github, now())
            .await),
        "claim ClaimRepositoryId"
    );
    fixture
        .machine
        .rule_runner_grant(&request(token(&grant_aud, "own", |_| {})), &github, now())
        .await
        .unwrap();
}

/// A request that names a held rule writes nothing until GitHub signed its token for that
/// rule: with the consumption log gone, a bad token is still refused as a bad token.
#[tokio::test]
async fn a_runner_without_a_github_token_reaches_no_record() {
    let fixture = fixture().await;
    let spec = fixture.runner_spec(&fixture.sealed("db"));
    let (rule, install) = fixture.runner_rule(&spec);
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    fixture
        .check_in(
            &check_in_with(token(&aud, "check-in", |_| {}), Some(install)),
            &counted(commit()),
        )
        .await
        .unwrap();
    fixture.machine.approvals.close();
    let forged = GithubToken::new("x".to_owned());
    let grant = RuleRunnerGrant {
        rule: rule.rule,
        token: forged.clone(),
        service: web(),
        commit: commit(),
        authority: CommitAuthority::Head,
        recipient: recipient(),
        holder: holder(),
        repository: ployz_core::BuildGrantRepository::parse("ployz-build/web").unwrap(),
        sealed: Some(fixture.record.clone()),
        reader: None,
    };
    let github = counted(commit());
    assert_eq!(
        why(fixture
            .machine
            .rule_runner_grant(&grant, &github, now())
            .await),
        "token"
    );
    // GitHub signed a check-in token, but it names no grant: refused before any record.
    let check_in_grant = RuleRunnerGrant {
        token: token(&aud, "as-grant", |_| {}),
        ..grant.clone()
    };
    assert_eq!(
        why(fixture
            .machine
            .rule_runner_grant(&check_in_grant, &github, now())
            .await),
        "Audience"
    );
    let built = fixture.runner_built(&rule);
    for (kind, slot) in [
        (ContainerKind::ServiceContainer, "service_container"),
        (ContainerKind::PreDeployHook, "pre_deploy_hook"),
    ] {
        let deploy = RuleRunnerDeploy {
            built: RuleBuilt {
                rule: rule.rule,
                token: forged.clone(),
                claim: built.clone(),
                reader: None,
            },
            deploy_lease: unheld_lease(),
            want: want(slot, &spec),
        };
        assert_eq!(
            why(fixture
                .machine
                .rule_runner_deploy(deploy, kind, &github, now())
                .await),
            "token"
        );
    }
    // A check-in token is GitHub's, but names no build: refused before any record too.
    let check_in_token = RuleRunnerDeploy {
        built: RuleBuilt {
            rule: rule.rule,
            token: token(&aud, "as-deploy", |_| {}),
            claim: built,
            reader: None,
        },
        deploy_lease: unheld_lease(),
        want: want("service_container", &spec),
    };
    assert_eq!(
        why(fixture
            .machine
            .rule_runner_deploy(
                check_in_token,
                ContainerKind::ServiceContainer,
                &github,
                now()
            )
            .await),
        "Audience"
    );
    // A grant's token names a grant's claim: no deploy takes it, before any record.
    let grant_claim = claim_for(fixture.cluster, &rule);
    let grant_as_deploy = RuleRunnerDeploy {
        built: RuleBuilt {
            rule: rule.rule,
            token: token(&grant_claim.audience().unwrap(), "grant-as-deploy", |_| {}),
            claim: grant_claim,
            reader: None,
        },
        deploy_lease: unheld_lease(),
        want: want("service_container", &spec),
    };
    assert_eq!(
        why(fixture
            .machine
            .rule_runner_deploy(
                grant_as_deploy,
                ContainerKind::ServiceContainer,
                &github,
                now()
            )
            .await),
        "Stage"
    );
}

#[tokio::test]
async fn a_runner_holds_only_its_rules_lease_and_deploys_only_under_it() {
    let fixture = fixture().await;
    let db = fixture.sealed("db-secret");
    let spec = fixture.runner_spec(&db);
    let (rule, install) = fixture.runner_rule(&spec);
    let aud = ployz_core::check_in_audience(&fixture.cluster);
    let github = counted(commit());
    fixture
        .check_in(
            &check_in_with(token(&aud, "check-in", |_| {}), Some(install)),
            &github,
        )
        .await
        .unwrap();
    let built = fixture.runner_built(&rule);
    let proof = |token: GithubToken, claim: &BuildClaim| RuleBuilt {
        rule: rule.rule,
        token,
        claim: claim.clone(),
        reader: None,
    };
    let built_proof = || proof(token(&built.audience().unwrap(), "built", |_| {}), &built);
    let acquire = |built: RuleBuilt, run: &str| RuleRunnerLease {
        built,
        step: RuleLeaseStep::Acquire {
            holder_run: ployz_core::DeploymentLogId::parse(run).unwrap(),
            resend_key: ployz_core::DeployLeaseResendKey::random(),
            ttl_seconds: 60,
        },
    };
    let lease = |request| fixture.machine.rule_runner_lease(request, &github, now());

    // Only a build of the rule's live generation takes a lease, never a check-in's or a
    // grant's token.
    let check_in_token = proof(token(&aud, "lease-check-in", |_| {}), &built);
    assert_eq!(why(lease(acquire(check_in_token, "a")).await), "Audience");
    let grant = claim_for(fixture.cluster, &rule);
    let grant_token = proof(
        token(&grant.audience().unwrap(), "lease-grant", |_| {}),
        &grant,
    );
    assert_eq!(why(lease(acquire(grant_token, "a")).await), "Stage");

    // A claim built with another attest key opened none of this Cluster's secrets.
    let foreign = BuildClaim {
        stage: BuildStage::Built {
            image: BuiltImageDigest::parse(&format!("sha256:{IMAGE}")).unwrap(),
            attest: ployz_core::authority::AttestKey::parse(&"9".repeat(64)).unwrap(),
        },
        ..built.clone()
    };
    let foreign_token = proof(
        token(&foreign.audience().unwrap(), "lease-foreign", |_| {}),
        &foreign,
    );
    assert_eq!(why(lease(acquire(foreign_token, "a")).await), "AttestKey");

    // Another Environment's lease is not the rule's to end.
    let other = fixture
        .machine
        .acquire_deploy_lease(ployz_core::AcquireDeployLeaseRequest {
            environment: Namespace::parse("other").unwrap(),
            holder_run: ployz_core::DeploymentLogId::parse("other").unwrap(),
            resend_key: ployz_core::DeployLeaseResendKey::random(),
            ttl_seconds: 60,
        })
        .await
        .unwrap();
    let DeployLeaseAcquired::Granted {
        lease_id: other, ..
    } = other
    else {
        panic!("the other Environment is free");
    };
    assert!(matches!(
        lease(RuleRunnerLease {
            built: built_proof(),
            step: RuleLeaseStep::Release { lease_id: other },
        })
        .await
        .unwrap(),
        RuleRunnerReply::LeaseReleased(DeployLeaseReleased::Lost)
    ));
    assert!(
        fixture
            .machine
            .deploy_leases
            .granted(&Namespace::parse("other").unwrap(), other)
    );
    assert!(matches!(
        lease(RuleRunnerLease {
            built: built_proof(),
            step: RuleLeaseStep::Renew { lease_id: other },
        })
        .await
        .unwrap(),
        RuleRunnerReply::LeaseRenewed(DeployLeaseRenewed::Lost)
    ));

    let RuleRunnerReply::LeaseAcquired(DeployLeaseAcquired::Granted { lease_id, .. }) =
        lease(acquire(built_proof(), "a")).await.unwrap()
    else {
        panic!("a built claim takes the free lease");
    };
    // The Server leased the rule's own Environment: a second run waits on it there.
    let RuleRunnerReply::LeaseAcquired(DeployLeaseAcquired::Held { holder_run, .. }) =
        lease(acquire(built_proof(), "b")).await.unwrap()
    else {
        panic!("a second run is held");
    };
    // The holder's name stays with the Server: it may be a person's run.
    assert_eq!(holder_run, None);

    let deploy = |deploy_lease| RuleRunnerDeploy {
        built: built_proof(),
        deploy_lease,
        want: want("service_container", &spec),
    };
    let held = ployz_core::DeployLease {
        environment: app(),
        lease_id,
    };
    let lost = |result: Result<EnsuredContainer, Error>| {
        assert!(
            matches!(result, Err(Error::DeployLeaseLost)),
            "refused as lost: {result:?}"
        );
    };
    // A lease of another Environment, or one this Server never granted, fences nothing in.
    lost(
        fixture
            .machine
            .rule_runner_deploy(
                deploy(ployz_core::DeployLease {
                    environment: Namespace::parse("other").unwrap(),
                    lease_id,
                }),
                ContainerKind::ServiceContainer,
                &github,
                now(),
            )
            .await,
    );
    lost(
        fixture
            .machine
            .rule_runner_deploy(
                deploy(unheld_lease()),
                ContainerKind::ServiceContainer,
                &github,
                now(),
            )
            .await,
    );
    // Once released, a late step of the run is refused too.
    let RuleRunnerReply::LeaseReleased(DeployLeaseReleased::Released {
        held_throughout: true,
    }) = lease(RuleRunnerLease {
        built: built_proof(),
        step: RuleLeaseStep::Release { lease_id },
    })
    .await
    .unwrap()
    else {
        panic!("the release says the lease was held throughout");
    };
    lost(
        fixture
            .machine
            .rule_runner_deploy(
                deploy(held),
                ContainerKind::ServiceContainer,
                &github,
                now(),
            )
            .await,
    );
}

#[tokio::test]
async fn a_runner_takes_no_lease_on_a_server_its_rule_does_not_name() {
    let fixture = fixture().await;
    let db = fixture.sealed("db-secret");
    let spec = fixture.runner_spec(&db);
    let (mut rule, install) = fixture.runner_rule(&spec);
    // Waypost carries a rule to every Server of the Cluster, not only the ones it names.
    rule.machines = vec![ployz_core::MachineId::random()];
    let held = HeldRule::new(
        Signed::sign(&rule, &fixture.signer).unwrap(),
        install.templates,
    )
    .unwrap();
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store.write_setting(crate::machine::waypost::setting::Value::Rule(Box::new(
                held,
            )))
        })
        .await
        .unwrap()
        .unwrap();
    let built = fixture.runner_built(&rule);
    let request = RuleRunnerLease {
        built: RuleBuilt {
            rule: rule.rule,
            token: token(&built.audience().unwrap(), "elsewhere", |_| {}),
            claim: built,
            reader: None,
        },
        step: RuleLeaseStep::Acquire {
            holder_run: ployz_core::DeploymentLogId::parse("a").unwrap(),
            resend_key: ployz_core::DeployLeaseResendKey::random(),
            ttl_seconds: 60,
        },
    };
    assert_eq!(
        why(fixture
            .machine
            .rule_runner_lease(request, &counted(commit()), now())
            .await),
        "Machine"
    );
}

/// A copy of `service` in `namespace` of `kind`, in `rotation`, running or exited.
fn copy(
    namespace: &str,
    service: &str,
    kind: ContainerKind,
    rotation: CopyRotation,
    running: bool,
) -> ContainerObservation {
    let resolved = requested(&json!({
        "name": service,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "ployz-build/web@sha256:".to_owned() + IMAGE, "pull_policy": "missing"}
    }))
    .to_resolved(
        ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
        ployz_core::ResolvedUpdateConfig::default(),
    )
    .unwrap();
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        container_id: ployz_core::ContainerId::parse("a".repeat(64)).unwrap(),
        display_name: format!("{service}-1"),
        created_at_unix_nanos: 0,
        machine_id: ployz_core::MachineId::random(),
        namespace: Namespace::parse(namespace).unwrap(),
        kind,
        runtime: if running {
            ployz_core::ContainerRuntimeObservation::Running {
                health: ployz_core::HealthObservation::NotConfigured,
            }
        } else {
            ployz_core::ContainerRuntimeObservation::Exited { code: 0 }
        },
        effective_healthcheck: None,
        resolved_spec: resolved,
        address: None,
        labels: BTreeMap::new(),
        rotation: Some(rotation),
        r#gen: None,
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

#[tokio::test]
async fn a_runner_lists_and_removes_only_its_rules_own_copies() {
    let fixture = fixture().await;
    let spec = fixture.runner_spec(&fixture.sealed("db-secret"));
    let (rule, _) = fixture.runner_rule(&spec);
    let service = ContainerKind::ServiceContainer;
    let hook = ContainerKind::PreDeployHook;
    let removes = |old: &ContainerObservation, made_by_rule, replacement_routed| {
        retire_wants(&rule, old, made_by_rule, replacement_routed)
            .map(|wants| {
                wants
                    .iter()
                    .map(|want| {
                        if matches!(want, ContainerWant::Out { .. }) {
                            "out"
                        } else if matches!(want, ContainerWant::Gone { .. }) {
                            "gone"
                        } else {
                            "other"
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("+")
            })
            .map_err(|refusal| format!("{refusal:?}"))
    };
    let cases = [
        // Copies listing and removal both stop at the rule's Environment and Services.
        (
            "another Environment",
            copy("other", "web", service, CopyRotation::In, true),
            true,
            true,
            Err("NotTheRules"),
        ),
        (
            "another Service",
            copy("app", "db", service, CopyRotation::In, true),
            true,
            true,
            Err("NotTheRules"),
        ),
        // A routed copy goes only once its routed replacement runs, and leaves routing first.
        (
            "a routed copy nothing replaced",
            copy("app", "web", service, CopyRotation::In, true),
            true,
            false,
            Err("NotReplaced"),
        ),
        (
            "a replaced routed copy",
            copy("app", "web", service, CopyRotation::In, true),
            false,
            true,
            Ok("out+gone"),
        ),
        // A copy out of routing goes only when this rule made it: a person's stays.
        (
            "a person's copy coming up",
            copy("app", "web", service, CopyRotation::Pending, true),
            false,
            false,
            Err("NotTheRules"),
        ),
        (
            "the rule's unhealthy copy",
            copy("app", "web", service, CopyRotation::Pending, false),
            true,
            false,
            Ok("gone"),
        ),
        (
            "the rule's copy out of routing",
            copy("app", "web", service, CopyRotation::Out, true),
            true,
            false,
            Ok("gone"),
        ),
        // A hook goes once it has exited.
        (
            "a running hook",
            copy("app", "web", hook, CopyRotation::Pending, true),
            true,
            true,
            Err("NotTheRules"),
        ),
        (
            "an exited hook",
            copy("app", "web", hook, CopyRotation::Pending, false),
            false,
            false,
            Ok("gone"),
        ),
    ];
    for (case, old, made_by_rule, replacement_routed, expected) in cases {
        assert_eq!(
            removes(&old, made_by_rule, replacement_routed),
            expected.map(str::to_owned).map_err(str::to_owned),
            "{case}"
        );
        assert_eq!(
            of_rule(&rule, &old),
            old.namespace == app() && old.service_name() == &web(),
            "{case} listed"
        );
    }
}

#[tokio::test]
async fn a_server_holds_and_lists_only_a_rule_a_trusted_key_signed() {
    let fixture = fixture().await;
    let spec = fixture.runner_spec(&fixture.sealed("db"));
    let (mut rule, install) = fixture.runner_rule(&spec);
    let listed = || async {
        fixture
            .machine
            .list_rules(ListRulesRequest {})
            .await
            .unwrap()
            .rules
    };
    let stranger = RuleInstall {
        rule: Signed::sign(&rule, &Signer::from_seed(&[9; 32])).unwrap(),
        ..install.clone()
    };
    assert!(matches!(
        fixture
            .machine
            .hold_rule(HoldRuleRequest { install: stranger })
            .await,
        Err(Error::RuleGrantRefused(_))
    ));
    assert!(listed().await.is_empty());

    for _ in 0..2 {
        let held = fixture
            .machine
            .hold_rule(HoldRuleRequest {
                install: install.clone(),
            })
            .await
            .unwrap();
        assert_eq!(held.generation, rule.generation);
    }
    assert_eq!(listed().await, vec![install.clone()]);

    rule.generation -= 1;
    let older = RuleInstall {
        rule: Signed::sign(&rule, &fixture.signer).unwrap(),
        ..install
    };
    assert!(matches!(
        fixture
            .machine
            .hold_rule(HoldRuleRequest { install: older })
            .await,
        Err(Error::RuleRunnerRefused(RuleRunnerRefusal::Install(
            RuleRefusal::Older { .. }
        )))
    ));

    let removed = ployz_core::DeviceKey::from(fixture.signer.public());
    let other = ployz_core::DeviceKey::from(Signer::from_seed(&[8; 32]).public());
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store.approve_device(other).unwrap();
            store
                .remove_key(
                    &crate::machine::KeyChangeHeld::for_test(),
                    ployz_core::authority::KeyRef::Signing { key: removed },
                )
                .unwrap();
        })
        .await
        .unwrap();
    assert!(
        listed().await.is_empty(),
        "a removed signer's rule stops counting"
    );
}
