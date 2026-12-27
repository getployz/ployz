use ployz_core::{
    DeviceKey, GithubToken, Namespace, ServiceName,
    authority::{
        AttestKey, AuthorityRefusal, Budget, BuildClaim, BuildStage, BuiltImageDigest, CommitSha,
        RuleEvidence, RuleProof, Signed, Signer, Timestamp, VerifiedBuild, rule::Builder,
    },
};
use serde_json::{Value, json};

use super::super::rule_grant::tests::{
    Fixture, claim_for, commit, fixture, fork, github, github_mut, now, rule_for, token_for,
};
use super::*;

const IMAGE: &str = "4444444444444444444444444444444444444444444444444444444444444444";

fn spec() -> Value {
    json!({
        "name": "web",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {
            "image": format!("ployz-build/web@sha256:{IMAGE}"),
            "pull_policy": "missing",
            "environment": {"PLAIN": "one"}
        },
        "pre_deploy": {"command": ["migrate"]}
    })
}

fn requested(spec: &Value) -> ployz_core::RequestedServiceSpec {
    serde_json::from_value(spec.clone()).unwrap()
}

fn want(kind: &str, key: &str, spec: &Value) -> ContainerWant {
    want_in("app", kind, key, spec)
}

fn want_in(namespace: &str, kind: &str, key: &str, spec: &Value) -> ContainerWant {
    let resolved = requested(spec)
        .to_resolved(
            ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
            ployz_core::ResolvedUpdateConfig::default(),
        )
        .unwrap();
    serde_json::from_value(
        json!({"state":"running", "rotation":"pending", "container":{"new":{
        "slot":{"namespace":namespace, "service":spec["name"], "kind":kind, "creation_key":key},
        "resolved_spec":resolved, "gen":1}}}),
    )
    .unwrap()
}

impl Fixture {
    fn attest(&self) -> AttestKey {
        self.machine
            .held_attest(self.machine.record().phase())
            .unwrap()
    }

    /// The fixture's rule at `generation`, approving `spec()`'s settings.
    fn deploy_rule(&self, generation: u64) -> ployz_core::authority::AutoDeployRule {
        let mut rule = rule_for(
            self.cluster,
            self.machine.record().id(),
            &self.signer,
            &self.record,
        );
        rule.generation = generation;
        rule.services[0].template = ployz_core::authority::rule::template(
            &requested(&spec()),
            &Namespace::parse("app").unwrap(),
        )
        .unwrap();
        rule
    }

    /// The image claim of the head's build under `rule`, sealed from `attest`.
    fn built(&self, rule: &ployz_core::authority::AutoDeployRule, attest: AttestKey) -> BuildClaim {
        BuildClaim {
            stage: BuildStage::Built {
                image: BuiltImageDigest::parse(&format!("sha256:{IMAGE}")).unwrap(),
                attest,
            },
            ..claim_for(self.cluster, rule)
        }
    }

    fn proof(
        &self,
        rule: &ployz_core::authority::AutoDeployRule,
        claim: &BuildClaim,
        token: String,
    ) -> RuleProof {
        RuleProof {
            rule: Signed::sign(rule, &self.signer).unwrap(),
            evidence: RuleEvidence::Online(GithubToken::new(token)),
            claim: Some(claim.clone()),
            reader: None,
        }
    }

    /// `proof` with `verified` in place of its token.
    fn offline(proof: &RuleProof, verified: VerifiedBuild) -> RuleProof {
        RuleProof {
            evidence: RuleEvidence::Verified(verified),
            ..proof.clone()
        }
    }

    /// Admit `want` under `proof`, checked online now, and answer the verified build this
    /// Machine issued.
    async fn issued(&self, want: ContainerWant, proof: &RuleProof) -> VerifiedBuild {
        self.machine
            .admit_rule_deploy(
                &want,
                proof,
                (&github(commit()), &NoRegistry),
                now(),
                &mut Budget::default(),
                Admit::Record,
            )
            .await
            .unwrap()
            .verified
            .expect("an online check issues a verified build")
    }

    async fn deploy(
        &self,
        want: ContainerWant,
        proof: &RuleProof,
        head: CommitSha,
        at: Timestamp,
    ) -> Result<(), Error> {
        self.machine
            .admit_rule_deploy(
                &want,
                proof,
                (&github(head), &NoRegistry),
                at,
                &mut Budget::default(),
                Admit::Record,
            )
            .await
            .map(drop)
    }
}

impl Fixture {
    /// Admit the hook in slot `key` under `proof` and take its place, as its create does.
    async fn create_hook(&self, key: &str, proof: &RuleProof) -> Result<(), Error> {
        self.create_hook_in("app", key, proof).await
    }

    async fn create_hook_in(
        &self,
        namespace: &str,
        key: &str,
        proof: &RuleProof,
    ) -> Result<(), Error> {
        let admitted = self
            .machine
            .admit_rule_deploy(
                &want_in(namespace, "pre_deploy_hook", key, &spec()),
                proof,
                (&github(commit()), &NoRegistry),
                now(),
                &mut Budget::default(),
                Admit::Record,
            )
            .await?;
        admitted
            .hook
            .expect("a hook's admission names its place")
            .take(&self.machine.approvals)
            .await
    }
}

/// A registry no GitHub rule reaches: its pull is a bug.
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

fn refused(result: Result<(), Error>) -> String {
    match result {
        Err(Error::RuleDeployRefused(RuleDeployRefusal::Rule(AuthorityRefusal::Mismatch {
            field,
        }))) => field.to_string(),
        Err(Error::RuleDeployRefused(RuleDeployRefusal::Proof(refusal))) => {
            format!("proof: {refusal}")
        }
        other => panic!("not a rule refusal: {other:?}"),
    }
}

fn after_expiry() -> Timestamp {
    Timestamp::from_millis(now().as_millis() + 3_600_000).unwrap()
}

#[tokio::test]
async fn an_image_token_that_names_a_foreign_attest_key_is_refused() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, AttestKey::from_bytes([0x77; 32]));
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "foreign"));
    assert_eq!(
        refused(
            fixture
                .deploy(
                    want("service_container", "k1", &spec()),
                    &proof,
                    commit(),
                    now()
                )
                .await
        ),
        "the attest key"
    );
}

#[tokio::test]
async fn a_claim_the_token_does_not_name_is_refused_as_the_audience() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let other = BuildClaim {
        stage: BuildStage::Built {
            image: BuiltImageDigest::from_bytes([0x66; 32]),
            attest: fixture.attest(),
        },
        ..claim.clone()
    };
    // Cloud relays the token of one image with the claim of another.
    let proof = fixture.proof(&rule, &claim, token_for(&other, "swap"));
    assert_eq!(
        refused(
            fixture
                .deploy(
                    want("service_container", "k1", &spec()),
                    &proof,
                    commit(),
                    now()
                )
                .await
        ),
        "an audience"
    );
}

fn moved() -> CommitSha {
    CommitSha::parse(&"9".repeat(40)).unwrap()
}

#[tokio::test]
async fn a_verified_build_creates_after_its_token_expired_and_the_branch_moved() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "verified"));
    let verified = fixture
        .issued(want("service_container", "k1", &spec()), &proof)
        .await;
    assert!(
        refused(
            fixture
                .deploy(
                    want("service_container", "k2", &spec()),
                    &proof,
                    moved(),
                    after_expiry()
                )
                .await
        )
        .starts_with("proof:"),
        "an expired token alone admits nothing"
    );
    fixture
        .deploy(
            want("service_container", "k2", &spec()),
            &Fixture::offline(&proof, verified),
            moved(),
            after_expiry(),
        )
        .await
        .unwrap();
}

/// A Server with Docker, asked again and again for web's and api's builds of `commit()`
/// under one rule.
struct Rebuilt {
    fixture: Fixture,
    machine: super::LocalMachine,
    rule: ployz_core::authority::AutoDeployRule,
    _docker: crate::docker::test_support::FakeDocker,
}

fn named(service: &str) -> Value {
    let mut spec = spec();
    spec["name"] = json!(service);
    spec["container"]["image"] = json!(format!("ployz-build/{service}@sha256:{IMAGE}"));
    spec
}

fn want_named(service: &str) -> ContainerWant {
    let mut want = want("service_container", "k", &named(service));
    if let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = &mut want
    {
        let id = if service == "web" { "c" } else { "d" };
        new.resolved_spec.service_id = ployz_core::ServiceId::parse(id.repeat(32)).unwrap();
    }
    want
}

impl Rebuilt {
    /// Both builds of `commit()`, once GitHub named it the head.
    async fn start() -> Self {
        let fixture = fixture().await;
        let (runtime, docker) =
            crate::docker::test_support::fake_runtime_with(Default::default()).await;
        let machine = fixture.machine.clone().with_containers(Some(runtime));
        let mut rule = fixture.deploy_rule(3);
        super::super::rule_grant::tests::with_api(&mut rule);
        for service in &mut rule.services {
            service.template = ployz_core::authority::rule::template(
                &requested(&named(service.name.as_str())),
                &Namespace::parse("app").unwrap(),
            )
            .unwrap();
        }
        let server = Self {
            fixture,
            machine,
            rule,
            _docker: docker,
        };
        server.read(commit(), 0).await;
        server
    }

    /// The proof of `service`'s build of `commit()`, finished long ago.
    async fn proven(&self, service: &str) -> RuleProof {
        let claim = BuildClaim {
            service: ServiceName::parse(service).unwrap(),
            ..self.fixture.built(&self.rule, self.fixture.attest())
        };
        let proof = self
            .fixture
            .proof(&self.rule, &claim, token_for(&claim, service));
        let verified = self.fixture.issued(want_named(service), &proof).await;
        Fixture::offline(&proof, verified)
    }

    /// Ask for a copy of `service` from its build of `commit()`.
    async fn present(&self, service: &str) -> Result<RuleAdmitted, Error> {
        let (github, registry) = (github(commit()), NoRegistry);
        self.machine
            .admit_rule_deploy(
                &want_named(service),
                &self.proven(service).await,
                (&github, &registry),
                now(),
                &mut Budget::default(),
                Admit::Record,
            )
            .await
    }

    /// A later build reads `head` from GitHub.
    async fn read(&self, head: CommitSha, seconds: u64) {
        let at = Timestamp::from_millis(Timestamp::now().as_millis() + seconds * 1000).unwrap();
        let read = ployz_decide::branch_head::read(head, at);
        self.machine.saw_head(&self.rule, read).await.unwrap();
    }

    /// Put a copy of `service` In: its build of `commit()` under `by`, or a person's version.
    async fn run(&self, id: u8, service: &str, by: Option<&AdmittedBy>) -> ployz_core::ContainerId {
        let namespace = Namespace::parse("app").unwrap();
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = want_named(service)
        else {
            unreachable!("a new container");
        };
        let mut spec = new.resolved_spec;
        let specs = self.machine.docker().unwrap().specs();
        let made = match by {
            Some(by) => specs.test_made_by(id, (&namespace, &spec), None, by).await,
            None => {
                spec.container.image = format!("ployz-build/{service}@sha256:{}", "6".repeat(64));
                specs.test_made(id, (&namespace, &spec), None).await
            }
        };
        specs.test_went_in(&made).await;
        made
    }

    async fn remove(&self, copy: &ployz_core::ContainerId) {
        let specs = self.machine.docker().unwrap().specs();
        specs.remove(copy).await.unwrap();
    }
}

#[tokio::test]
async fn a_finished_build_ships_only_while_its_commit_is_the_newest() {
    let server = Rebuilt::start().await;
    server.present("web").await.unwrap();
    server.read(moved(), 1).await;
    assert_eq!(refused(server.present("web").await.map(drop)), "a commit");
    server.read(commit(), 2).await;
    server.present("web").await.unwrap();

    // GitHub dates one answer a day ahead. The next push still ships.
    server.read(moved(), 86_400).await;
    assert_eq!(refused(server.present("web").await.map(drop)), "a commit");
    server.read(commit(), 3).await;
    server.present("web").await.unwrap();
}

#[tokio::test]
async fn a_push_is_kept_by_the_commit_it_runs_and_still_counts_as_its_build() {
    let server = Rebuilt::start().await;
    let proof = server.proven("web").await;
    let admitted = (server.machine)
        .admit_spec(&want_named("web"), Some(&proof), &[], Admit::Record)
        .await
        .unwrap()
        .unwrap();
    let kept = admitted.kept().unwrap();
    assert_eq!((kept.commit, kept.signed.len()), (Some(commit()), 0));

    let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = want_named("web")
    else {
        unreachable!("a new container");
    };
    let (namespace, spec) = (new.slot.namespace, new.resolved_spec);
    let specs = server.machine.docker().unwrap().specs();
    (specs.test_made_by(1, (&namespace, &spec), Some(kept), admitted.by())).await;
    let serving = ployz_core::RecallVersionsRequest {
        namespace,
        service: spec.name,
        service_id: spec.service_id,
        versions: admitted.by().rule_build().into_iter().collect(),
        rule: None,
    };
    let memories = specs.recall_versions(serving).await.unwrap();
    assert!(matches!(memories.as_slice(), [memory] if memory.last_run.is_some()));
}

/// The same commit ships again after its copy failed, and not after a later copy took over,
/// as a person's rollback does, until the branch comes back to it.
#[tokio::test]
async fn a_retry_never_undoes_what_replaced_its_commit() {
    let server = Rebuilt::start().await;
    let admitted = server.present("web").await.unwrap();
    let copy = server.run(1, "web", Some(&admitted.by)).await;
    server.remove(&copy).await;
    let admitted = server.present("web").await.unwrap();
    let copy = server.run(2, "web", Some(&admitted.by)).await;

    server.run(3, "web", None).await;
    server.present("web").await.unwrap();
    server.remove(&copy).await;
    server.read(commit(), 1).await;
    assert_eq!(
        refused(server.present("web").await.map(drop)),
        "a version that still runs"
    );

    server.read(moved(), 2).await;
    server.read(commit(), 3).await;
    server.present("web").await.unwrap();
}

/// web and api under one rule never answer for each other: api's rollback stands while web
/// still runs the push, and an api that crashed on it can have it again after web was
/// deployed by a person.
#[tokio::test]
async fn a_rule_s_services_never_answer_for_each_other() {
    for api_crashed in [false, true] {
        let server = Rebuilt::start().await;
        let web = server.present("web").await.unwrap();
        server.run(1, "web", Some(&web.by)).await;
        let api = server.present("api").await.unwrap();
        let api = server.run(2, "api", Some(&api.by)).await;
        server.remove(&api).await;
        if api_crashed {
            server.run(3, "web", None).await;
            server.present("api").await.unwrap();
        } else {
            server.run(3, "api", None).await;
            assert_eq!(
                refused(server.present("api").await.map(drop)),
                "a version that still runs"
            );
            server.present("web").await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_verified_build_stands_only_for_its_own_build_service_and_generation() {
    let fixture = fixture().await;
    let mut rule = fixture.deploy_rule(3);
    // The rule covers a second Service with the same settings, so only the verified
    // build tells their builds apart.
    let api = ServiceName::parse("api").unwrap();
    let mut api_spec = spec();
    api_spec["name"] = json!("api");
    let mut covered = rule.services[0].clone();
    covered.name = api.clone();
    covered.template = ployz_core::authority::rule::template(
        &requested(&api_spec),
        &Namespace::parse("app").unwrap(),
    )
    .unwrap();
    rule.services.insert(0, covered);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "own"));
    let verified = fixture
        .issued(want("service_container", "k1", &spec()), &proof)
        .await;
    let offline = |claim: &BuildClaim, verified| RuleProof {
        claim: Some(claim.clone()),
        ..Fixture::offline(&proof, verified)
    };
    let fixture = &fixture;
    let creates = |spec: &Value, proof: RuleProof| {
        let want = want("service_container", "k2", spec);
        async move { fixture.deploy(want, &proof, moved(), after_expiry()).await }
    };

    let forged = VerifiedBuild::from_bytes([0x5a; 32]);
    assert_eq!(
        refused(creates(&spec(), offline(&claim, forged)).await),
        "a verified build"
    );
    let other_image = "6".repeat(64);
    let mut other_spec = spec();
    other_spec["container"]["image"] = json!(format!("ployz-build/web@sha256:{other_image}"));
    let other = BuildClaim {
        stage: BuildStage::Built {
            image: BuiltImageDigest::parse(&format!("sha256:{other_image}")).unwrap(),
            attest: fixture.attest(),
        },
        ..claim.clone()
    };
    assert_eq!(
        refused(creates(&other_spec, offline(&other, verified)).await),
        "a verified build"
    );
    let mut api_want = want("service_container", "k3", &api_spec);
    if let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = &mut api_want
    {
        new.slot.service = api.clone();
    }
    let moved_to_api = BuildClaim {
        service: api,
        ..claim.clone()
    };
    assert_eq!(
        refused(
            fixture
                .deploy(
                    api_want,
                    &offline(&moved_to_api, verified),
                    moved(),
                    after_expiry()
                )
                .await
        ),
        "a verified build"
    );

    // Approving the rule again: generation 4 reaches this Machine with its first push.
    let mut next = rule.clone();
    next.generation = 4;
    let claim4 = fixture.built(&next, fixture.attest());
    fixture
        .issued(
            want("service_container", "k4", &spec()),
            &fixture.proof(&next, &claim4, token_for(&claim4, "next")),
        )
        .await;
    assert_eq!(
        refused(creates(&spec(), offline(&claim, verified)).await),
        "a generation",
        "the older approval's proof, as Cloud kept it"
    );
    let under_next = RuleProof {
        rule: Signed::sign(&next, &fixture.signer).unwrap(),
        ..offline(&claim4, verified)
    };
    assert_eq!(
        refused(creates(&spec(), under_next).await),
        "a verified build",
        "the older build's MAC under the newer approval"
    );
}

#[tokio::test]
async fn a_verified_build_stops_once_the_rules_signer_is_removed() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "removed"));
    let verified = fixture
        .issued(want("service_container", "k1", &spec()), &proof)
        .await;
    let device = DeviceKey::from(fixture.signer.public()).code();
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store
                .remove_by_code(&crate::machine::KeyChangeHeld::for_test(), device)
                .unwrap();
        })
        .await
        .unwrap();
    let result = fixture
        .deploy(
            want("service_container", "k2", &spec()),
            &Fixture::offline(&proof, verified),
            moved(),
            after_expiry(),
        )
        .await;
    assert!(
        matches!(
            result,
            Err(Error::RuleDeployRefused(RuleDeployRefusal::Rule(
                AuthorityRefusal::UnknownKey { .. }
            )))
        ),
        "{result:?}"
    );
}

/// No retired builder can build, so the verified build here is made directly: the check
/// is that a Server refuses the build before it trusts any MAC.
#[tokio::test]
async fn a_verified_build_under_a_retired_builder_is_refused() {
    let fixture = fixture().await;
    let lab = "a19b4fca3adea371c25ec29f181e8c7d21037d1e";
    let mut rule = fixture.deploy_rule(3);
    github_mut(&mut rule).builder = Builder {
        r#ref: format!("getployz/build/.github/workflows/build.yml@{lab}"),
        sha: CommitSha::parse(lab).unwrap(),
    };
    let claim = fixture.built(&rule, fixture.attest());
    let signed = Signed::sign(&rule, &fixture.signer).unwrap();
    let key = fixture
        .machine
        .held_sealing_key(fixture.machine.record().phase())
        .unwrap();
    let verified = issue(
        &CheckedOnline {
            rule: &signed,
            claim: &claim,
        },
        &key,
    )
    .unwrap();
    let result = fixture
        .deploy(
            want("service_container", "k1", &spec()),
            &RuleProof {
                rule: signed,
                evidence: RuleEvidence::Verified(verified),
                claim: Some(claim),
                reader: None,
            },
            moved(),
            after_expiry(),
        )
        .await;
    assert!(
        matches!(
            result,
            Err(Error::RuleDeployRefused(RuleDeployRefusal::Rule(
                AuthorityRefusal::RetiredBuilder { .. }
            )))
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_push_runs_its_hook_once() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "hook"));
    fixture.create_hook("h1", &proof).await.unwrap();
    // A resend of the same slot adopts the hook that ran.
    fixture.create_hook("h1", &proof).await.unwrap();
    assert_eq!(
        refused(fixture.create_hook("h2", &proof).await),
        "a hook run"
    );
}

/// A hook a rule admitted whose create never ran, as when its caller's key went before the
/// create's turn, leaves its push's place: a valid retry in another slot is admitted.
#[tokio::test]
async fn a_hook_admitted_without_a_create_leaves_its_place() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "hook"));
    fixture
        .deploy(
            want("pre_deploy_hook", "h1", &spec()),
            &proof,
            commit(),
            now(),
        )
        .await
        .unwrap();
    fixture.create_hook("h2", &proof).await.unwrap();
}

#[tokio::test]
async fn a_newer_generation_refuses_every_proof_below_it() {
    let fixture = fixture().await;
    let old = fixture.deploy_rule(3);
    let claim = fixture.built(&old, fixture.attest());
    let stale = fixture.proof(&old, &claim, token_for(&claim, "old"));
    let new = fixture.deploy_rule(4);
    let claim4 = fixture.built(&new, fixture.attest());
    let current = fixture.proof(&new, &claim4, token_for(&claim4, "new"));
    fixture
        .deploy(
            want("service_container", "k1", &spec()),
            &current,
            commit(),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(
        refused(
            fixture
                .deploy(
                    want("service_container", "k2", &spec()),
                    &stale,
                    commit(),
                    now()
                )
                .await
        ),
        "a generation"
    );
}

/// The fixture's Server with a Docker that makes, starts and lists Containers, called by
/// an Operator.
struct Running {
    fixture: Fixture,
    operator: LocalMachine,
    socket: LocalMachine,
    docker: crate::docker::test_support::FakeDocker,
}

impl Running {
    async fn start() -> Self {
        let fixture = fixture().await;
        let (runtime, docker) = crate::docker::test_support::fake_runtime_with(
            crate::docker::test_support::FakeDocker {
                named_containers: Some(Default::default()),
                list_named: true,
                ..Default::default()
            },
        )
        .await;
        let machine = fixture.machine.clone().with_containers(Some(runtime));
        let socket = machine.clone().on_local_socket();
        let operator = machine.at_operator_scope();
        let head = ployz_decide::branch_head::read(commit(), Timestamp::now());
        let rule = fixture.deploy_rule(3);
        operator.saw_head(&rule, head).await.unwrap();
        Self {
            fixture,
            operator,
            socket,
            docker,
        }
    }

    async fn admit(
        &self,
        key: &str,
        spec: &Value,
        proof: Option<&RuleProof>,
    ) -> Result<crate::machine::AdmittedSpec, AuthorityRefusal> {
        Self::admit_on(&self.operator, key, spec, proof).await
    }

    async fn admit_on(
        machine: &LocalMachine,
        key: &str,
        spec: &Value,
        proof: Option<&RuleProof>,
    ) -> Result<crate::machine::AdmittedSpec, AuthorityRefusal> {
        let want = want("service_container", key, spec);
        match machine.admit_spec(&want, proof, &[], Admit::Record).await {
            Ok(admitted) => Ok(admitted.expect("a creation")),
            Err(
                Error::DeployRefused(refusal)
                | Error::RuleDeployRefused(RuleDeployRefusal::Rule(refusal)),
            ) => Err(refusal),
            Err(error) => panic!("{error}"),
        }
    }

    /// The copy of `spec()` in slot `key`, made and started under `proof`, or with nothing
    /// signed.
    async fn copy(&self, key: &str, proof: Option<&RuleProof>) -> ployz_core::ContainerId {
        let admitted = self.admit(key, &spec(), proof).await.unwrap();
        let want = want("service_container", key, &spec());
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &want
        else {
            panic!("{want:?}")
        };
        let slot = new.slot.clone();
        drop(self.operator.ensure_container(want, Some(admitted)).await);
        match self
            .operator
            .container_now(&ployz_core::ContainerLocator::Key(slot))
            .await
            .unwrap()
        {
            ployz_core::ContainerNow::Present(copy) => copy.container_id,
            absent => panic!("{absent:?}"),
        }
    }

    async fn rotate(&self, id: &ployz_core::ContainerId, to: &ployz_core::CopyRotation) {
        let specs = self.operator.docker().unwrap().specs();
        specs.test_rotated(id, to).await;
    }

    fn set_status(&self, id: &ployz_core::ContainerId, status: &str) {
        let containers = self.docker.named_containers.as_ref().unwrap();
        let mut containers = containers.lock().unwrap();
        let copy = containers
            .values_mut()
            .find(|copy| copy["Id"] == id.as_str())
            .expect("a copy Docker holds");
        copy["State"] = json!({"Status": status, "Running": status == "running"});
    }

    /// GitHub names `head` the branch's newest commit, a second after the last one it named.
    async fn moves_to(&self, rule: &ployz_core::authority::AutoDeployRule, head: CommitSha) {
        let specs = self.operator.docker().unwrap().specs();
        let last = specs.branch_head(rule.rule).await.unwrap().unwrap();
        let read = ployz_decide::branch_head::read(head, last.at.plus(1000));
        self.operator.saw_head(rule, read).await.unwrap();
    }

    async fn start_refusal(&self, id: &ployz_core::ContainerId) -> Option<AuthorityRefusal> {
        self.operator
            .operator_start_refusal(self.operator.docker().unwrap(), id, None)
            .await
            .unwrap()
    }
}

/// Signing a rule again stops what it hasn't run yet. The copy it ran keeps starting, and
/// repeats with nothing signed only while it runs in rotation.
#[tokio::test]
async fn a_rule_signed_again_stops_only_what_it_never_ran() {
    let server = Running::start().await;
    let fixture = &server.fixture;
    let old = fixture.deploy_rule(3);
    let claim = fixture.built(&old, fixture.attest());
    let online = fixture.proof(&old, &claim, token_for(&claim, "old"));
    let verified = fixture
        .issued(want("service_container", "k0", &spec()), &online)
        .await;
    let proof = Fixture::offline(&online, verified);

    let ran = server.copy("k1", Some(&proof)).await;
    server.rotate(&ran, &ployz_core::CopyRotation::In).await;
    server
        .docker
        .refuse_next_start
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let never_ran = server.copy("k2", Some(&proof)).await;
    let pulling = server.admit("k3", &spec(), Some(&proof)).await.unwrap();
    assert_eq!(
        pulling.still_holds(Error::ApprovalRecord).await.unwrap(),
        Ok(())
    );

    let new = fixture.deploy_rule(4);
    let claim4 = fixture.built(&new, fixture.attest());
    fixture
        .deploy(
            want("service_container", "k4", &spec()),
            &fixture.proof(&new, &claim4, token_for(&claim4, "new")),
            commit(),
            now(),
        )
        .await
        .unwrap();

    let replaced = AuthorityRefusal::Mismatch {
        field: MismatchField::Generation,
    };
    assert_eq!(
        pulling.still_holds(Error::ApprovalRecord).await.unwrap(),
        Err(replaced.clone())
    );
    assert_eq!(server.start_refusal(&ran).await, None);
    assert_eq!(
        server.start_refusal(&never_ran).await,
        None,
        "the version it runs serves already"
    );
    let repeated = server.admit("k5", &spec(), None).await.unwrap();
    assert!(matches!(
        repeated.by(),
        AdmittedBy::Rule { generation: 3, .. }
    ));
    assert_eq!(
        repeated.still_holds(Error::ApprovalRecord).await.unwrap(),
        Ok(())
    );
    let mut other = spec();
    *other.pointer_mut("/container/environment/PLAIN").unwrap() = json!("two");
    assert_eq!(
        server.admit("k6", &other, None).await.unwrap_err(),
        AuthorityRefusal::NeedsSignature
    );

    let held =
        ployz_core::CopyRotation::Held(ployz_core::DeploymentLogId::parse("replacing").unwrap());
    for (rotation, status) in [
        (ployz_core::CopyRotation::In, "exited"),
        (ployz_core::CopyRotation::In, "restarting"),
        (held.clone(), "running"),
        (held, "exited"),
        (ployz_core::CopyRotation::Pending, "running"),
        (ployz_core::CopyRotation::Out, "running"),
        (ployz_core::CopyRotation::Out, "exited"),
    ] {
        server.rotate(&ran, &rotation).await;
        server.set_status(&ran, status);
        let left = format!("the only copy that ran is {rotation:?} and {status}");
        assert_eq!(server.start_refusal(&ran).await, None, "{left}");
        assert_eq!(
            server.start_refusal(&never_ran).await,
            Some(replaced.clone()),
            "{left}"
        );
        assert_eq!(
            server.admit("k7", &spec(), None).await.err(),
            Some(AuthorityRefusal::NeedsSignature),
            "{left}"
        );
    }

    server.rotate(&ran, &ployz_core::CopyRotation::In).await;
    server.set_status(&ran, "running");
    server.admit("k7", &spec(), None).await.unwrap();
    let code = DeviceKey::from(fixture.signer.public()).code();
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store
                .remove_by_code(&crate::machine::KeyChangeHeld::for_test(), code)
                .unwrap();
        })
        .await
        .unwrap();
    assert!(server.start_refusal(&ran).await.is_some());
    assert!(server.admit("k8", &spec(), None).await.is_err());
}

/// A drain, or a lost replica made again, repeats a copy with nothing signed. The repeat
/// counts as the push it repeats: that push can be sent again once the copy fails, and not
/// after a person rolled it back. Nor does repeating what ran before a push hold the push up.
#[tokio::test]
async fn a_repeated_copy_counts_as_the_one_it_repeats() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Then {
        Fails,
        RolledBack,
        /// The push fails first, and the copy it was to replace is the one repeated.
        OlderRepeated,
    }
    for then in [Then::Fails, Then::RolledBack, Then::OlderRepeated] {
        let server = Running::start().await;
        let fixture = &server.fixture;
        let rule = fixture.deploy_rule(3);
        let claim = fixture.built(&rule, fixture.attest());
        let online = fixture.proof(&rule, &claim, token_for(&claim, "push"));
        let verified = fixture
            .issued(want("service_container", "k0", &spec()), &online)
            .await;
        let push = Fixture::offline(&online, verified);
        let docker = server.operator.docker().unwrap();
        let specs = docker.specs();

        let first = server.copy("k1", Some(&push)).await;
        server.rotate(&first, &ployz_core::CopyRotation::In).await;
        let ran = docker.lifecycle().admitted_by(&first).await.unwrap();
        if then == Then::OlderRepeated {
            server.moves_to(&rule, moved()).await;
            server.moves_to(&rule, commit()).await;
            let failed = server.copy("k2", Some(&push)).await;
            specs.remove(&failed).await.unwrap();
        }
        let repeated = server.copy("k3", None).await;
        server
            .rotate(&repeated, &ployz_core::CopyRotation::In)
            .await;
        specs.remove(&first).await.unwrap();
        let asked = ployz_core::RecallVersionsRequest {
            namespace: Namespace::parse("app").unwrap(),
            service: ployz_core::ServiceName::parse("web").unwrap(),
            service_id: ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
            versions: vec![ran.unwrap().rule_build().unwrap()],
            rule: None,
        };
        let memory = specs.recall_versions(asked).await.unwrap();
        assert!(
            memory[0].held,
            "a Server that only ran the repeat remembers the push"
        );
        if then == Then::RolledBack {
            let spec = docker.observation().spec(&repeated).await.unwrap();
            let mut spec = spec.unwrap();
            spec.container.image = format!("ployz-build/web@sha256:{}", "6".repeat(64));
            let app = Namespace::parse("app").unwrap();
            let signed = specs.test_made(9, (&app, &spec), None).await;
            specs.test_went_in(&signed).await;
        }
        specs.remove(&repeated).await.unwrap();

        let again = server.admit("k4", &spec(), Some(&push)).await;
        let expected = (then == Then::RolledBack).then_some(AuthorityRefusal::Mismatch {
            field: MismatchField::Replaced,
        });
        assert_eq!(again.err(), expected, "{then:?}");
    }
}

/// A person's version counts by when it took over. Moving it, or sending it again while it
/// serves alone, never holds up a push that failed to start before that. Finishing a rollback
/// that stopped halfway does end the push it rolls back, however often that was sent since.
#[tokio::test]
async fn a_signed_copy_takes_over_only_from_what_serves_beside_it() {
    for halfway in [false, true] {
        let server = Running::start().await;
        let fixture = &server.fixture;
        let rule = fixture.deploy_rule(3);
        let claim = fixture.built(&rule, fixture.attest());
        let online = fixture.proof(&rule, &claim, token_for(&claim, "push"));
        let verified = fixture
            .issued(want("service_container", "k0", &spec()), &online)
            .await;
        let push = Fixture::offline(&online, verified);
        let specs = server.operator.docker().unwrap().specs();
        let app = Namespace::parse("app").unwrap();
        let mut signed = spec();
        *signed.pointer_mut("/container/environment/PLAIN").unwrap() = json!("signed");
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = want("service_container", "k9", &signed)
        else {
            unreachable!("a new container");
        };
        let signed = (&app, &new.resolved_spec);

        let mut pushed = Vec::new();
        if halfway {
            let first = server.copy("k1", Some(&push)).await;
            server.rotate(&first, &ployz_core::CopyRotation::In).await;
            pushed.push(first);
        }
        let old = specs.test_made(9, signed, None).await;
        specs.test_went_in(&old).await;
        pushed.push(server.copy("k2", Some(&push)).await);
        if !halfway {
            specs.remove(&pushed.remove(0)).await.unwrap();
        }
        let again = specs.test_made(10, signed, None).await;
        specs.test_went_in(&again).await;
        for copy in pushed.iter().chain([&old]) {
            specs.remove(copy).await.unwrap();
        }

        let expected = halfway.then_some(AuthorityRefusal::Mismatch {
            field: MismatchField::Replaced,
        });
        for caller in [&server.operator, &server.socket] {
            let sent = Running::admit_on(caller, "k3", &spec(), Some(&push)).await;
            assert_eq!(sent.err(), expected, "halfway: {halfway}");
        }
    }
}

/// GitHub that answers the read at `at` only once `release` fires, telling `reached` it
/// was asked.
struct Slow {
    inner: super::super::rule_grant::FixedGithub,
    at: SlowAt,
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[derive(PartialEq)]
enum SlowAt {
    Head,
    Token,
}

impl Slow {
    fn new(inner: super::super::rule_grant::FixedGithub, at: SlowAt) -> Self {
        Self {
            inner,
            at,
            reached: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        }
    }

    async fn wait(&self, at: SlowAt) {
        if self.at == at {
            self.reached.notify_one();
            self.release.notified().await;
        }
    }
}

impl Github for Slow {
    async fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<ployz_core::authority::GithubClaims, crate::github::oidc::TokenRefusal> {
        self.inner.verify(token, now).await
    }

    async fn claims(
        &self,
        rule: &ployz_core::authority::AutoDeployRule,
        token: &str,
        authority: &ployz_core::authority::CommitAuthority,
        now: Timestamp,
    ) -> Result<ployz_core::authority::GithubClaims, crate::github::oidc::ProofRefusal> {
        self.wait(SlowAt::Token).await;
        self.inner.claims(rule, token, authority, now).await
    }

    async fn head(
        &self,
        repository_id: u64,
        branch: &str,
        reader: Option<&GithubToken>,
    ) -> Result<ployz_core::BranchHead, crate::github::head::HeadError> {
        self.wait(SlowAt::Head).await;
        self.inner.head(repository_id, branch, reader).await
    }
}

#[tokio::test]
async fn a_newer_generation_landing_during_the_head_read_refuses_the_older_one() {
    let fixture = fixture().await;
    let old = fixture.deploy_rule(3);
    let claim = fixture.built(&old, fixture.attest());
    let stale = fixture.proof(&old, &claim, token_for(&claim, "old"));
    let new = fixture.deploy_rule(4);
    let claim4 = fixture.built(&new, fixture.attest());
    let current = fixture.proof(&new, &claim4, token_for(&claim4, "new"));
    let slow = Slow::new(github(commit()), SlowAt::Head);
    let first = want("service_container", "k1", &spec());
    let mut budget = Budget::default();
    let (in_flight, ()) = tokio::join!(
        fixture.machine.admit_rule_deploy(
            &first,
            &stale,
            (&slow, &NoRegistry),
            now(),
            &mut budget,
            Admit::Record,
        ),
        async {
            slow.reached.notified().await;
            fixture
                .deploy(
                    want("service_container", "k2", &spec()),
                    &current,
                    commit(),
                    now(),
                )
                .await
                .unwrap();
            slow.release.notify_one();
        }
    );
    assert_eq!(refused(in_flight.map(drop)), "a generation");
}

#[tokio::test]
async fn an_ended_rule_deploys_nothing() {
    let fixture = fixture().await;
    let mut rule = fixture.deploy_rule(4);
    rule.ended = true;
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "ended"));
    assert_eq!(
        refused(
            fixture
                .deploy(
                    want("service_container", "k1", &spec()),
                    &proof,
                    commit(),
                    now()
                )
                .await
        ),
        "an ended rule"
    );
}

/// The end reaches this Server only as a rule it holds, as it does from another Server:
/// nothing deployed under it, so no mark rose.
#[tokio::test]
async fn a_held_end_refuses_the_older_live_rule_and_leaves_its_copies_standing() {
    let fixture = fixture().await;
    let live = fixture.deploy_rule(3);
    let claim = fixture.built(&live, fixture.attest());
    let proof = fixture.proof(&live, &claim, token_for(&claim, "live"));
    let hold = |rule: &ployz_core::authority::AutoDeployRule| {
        fixture.machine.hold_rule(ployz_core::HoldRuleRequest {
            install: ployz_core::RuleInstall {
                rule: Signed::sign(rule, &fixture.signer).unwrap(),
                templates: [(ServiceName::parse("web").unwrap(), requested(&spec()))].into(),
            },
        })
    };
    let deploy = |key: &'static str, proof: RuleProof| {
        let fixture = &fixture;
        async move {
            let want = want("service_container", key, &spec());
            fixture
                .machine
                .admit_rule_deploy(
                    &want,
                    &proof,
                    (&github(commit()), &NoRegistry),
                    now(),
                    &mut Budget::default(),
                    Admit::Record,
                )
                .await
        }
    };
    hold(&live).await.unwrap();
    let by = deploy("k1", proof.clone()).await.unwrap().by;

    let mut end = live.clone();
    end.generation = 4;
    end.ended = true;
    assert_eq!(hold(&end).await.unwrap().generation, 4);
    assert!(
        hold(&live).await.is_err(),
        "the older live rule is held again"
    );
    assert_eq!(
        refused(deploy("k2", proof.clone()).await.map(drop)),
        "an ended rule"
    );
    let signed = Signed::sign(&live, &fixture.signer).unwrap();
    let web = ServiceName::parse("web").unwrap();
    assert_eq!(
        build_refused(
            fixture
                .machine
                .check_rule_build(
                    (&signed, &CommitAuthority::Head),
                    &live.namespace,
                    (&web, commit()),
                    now(),
                )
                .await
        ),
        "an ended rule"
    );
    assert_eq!(
        fixture
            .machine
            .standing()
            .admits(&by, Error::ApprovalRecord)
            .await
            .unwrap(),
        Ok(()),
        "a copy the rule made before its end still starts"
    );

    let mut again = live.clone();
    again.generation = 5;
    hold(&again).await.unwrap();
    assert_eq!(refused(deploy("k3", proof).await.map(drop)), "a generation");
    let claim = fixture.built(&again, fixture.attest());
    let proof = fixture.proof(&again, &claim, token_for(&claim, "again"));
    deploy("k4", proof).await.unwrap();
}

#[tokio::test]
async fn a_changed_setting_is_refused_as_the_payload() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "payload"));
    let mut privileged = spec();
    privileged["container"]["privileged"] = json!(true);
    assert_eq!(
        refused(
            fixture
                .deploy(
                    want("service_container", "k1", &privileged),
                    &proof,
                    commit(),
                    now()
                )
                .await
        ),
        "a payload"
    );
}

#[tokio::test]
async fn a_new_builds_token_is_charged_to_the_same_budget_as_the_rule() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "built-1"));
    let attempt = |left: usize| {
        let mut budget = Budget::default();
        for _ in left..8 {
            budget.reserve_one().unwrap();
        }
        budget
    };
    let mut one_left = attempt(1);
    let result = fixture
        .machine
        .admit_rule_deploy(
            &want("service_container", "k1", &spec()),
            &proof,
            (&github(commit()), &NoRegistry),
            now(),
            &mut one_left,
            Admit::Record,
        )
        .await;
    assert!(
        matches!(
            result,
            Err(Error::RuleDeployRefused(RuleDeployRefusal::Rule(
                AuthorityRefusal::Overspent
            )))
        ),
        "{result:?}"
    );
    let mut two_left = attempt(2);
    fixture
        .machine
        .admit_rule_deploy(
            &want("service_container", "k1", &spec()),
            &proof,
            (&github(commit()), &NoRegistry),
            now(),
            &mut two_left,
            Admit::Record,
        )
        .await
        .unwrap();
}

/// A rule deploy through this Server's own socket is admitted under the rule, as from
/// anywhere else, so its copy keeps its name and the next deploy under the rule finds it
/// signed instead of replacing it again.
#[tokio::test]
async fn a_rule_deploy_through_the_servers_socket_is_admitted_under_the_rule() {
    let fixture = fixture().await;
    let rule = fixture.deploy_rule(3);
    let claim = fixture.built(&rule, fixture.attest());
    let online = fixture.proof(&rule, &claim, token_for(&claim, "socket"));
    let verified = fixture
        .issued(want("service_container", "k1", &spec()), &online)
        .await;
    let admitted = fixture
        .machine
        .clone()
        .on_local_socket()
        .admit_spec(
            &want("service_container", "k2", &spec()),
            Some(&Fixture::offline(&online, verified)),
            &[],
            Admit::Record,
        )
        .await
        .unwrap()
        .expect("a new Container's admission");
    assert!(
        matches!(admitted.by(), AdmittedBy::Rule { .. }),
        "{admitted:?}"
    );
    assert_eq!(admitted.admission(), ployz_core::Admission::Signed);
}

impl Fixture {
    /// The preview `nonce` of `rule` on this Server.
    fn preview(&self, rule: &ployz_core::authority::AutoDeployRule, nonce: &str) -> Namespace {
        self.preview_of(rule, nonce)
    }

    /// The fixture's rule as a preview rule of the Environment `app`, approving `spec()` in
    /// every preview, built from any branch.
    fn preview_rule(&self) -> ployz_core::authority::AutoDeployRule {
        let mut rule = self.deploy_rule(3);
        if let ployz_core::authority::RuleSource::Github(github) = &mut rule.source {
            github.branch = String::new();
        }
        rule.services[0].template = ployz_core::authority::preview_template(
            &requested(&spec()),
            &self.preview(&rule, "00000000"),
            false,
        )
        .unwrap();
        rule.preview = Some(ployz_core::authority::PreviewTerms {
            parent: uuid::Uuid::nil(),
            pushers: Vec::new(),
            pinned: Vec::new(),
        });
        rule
    }
}

/// A push to any branch deploys into each preview, whose hooks run once each, so a second
/// preview at the same push seeds its own database.
#[tokio::test]
async fn a_preview_rule_deploys_a_push_and_runs_its_hook_once_in_each_preview() {
    let fixture = fixture().await;
    let rule = fixture.preview_rule();
    let claim = fixture.built(&rule, fixture.attest());
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "preview"));
    let [first, second] = ["0000aaaa", "0000bbbb"].map(|nonce| fixture.preview(&rule, nonce));
    fixture
        .create_hook_in(first.as_str(), "h1", &proof)
        .await
        .unwrap();
    fixture
        .create_hook_in(second.as_str(), "h2", &proof)
        .await
        .unwrap();
    assert_eq!(
        refused(fixture.create_hook_in(first.as_str(), "h3", &proof).await),
        "a hook run"
    );
    assert_eq!(
        refused(fixture.create_hook("h4", &proof).await),
        "an Environment",
        "a preview rule deploys nothing into its Parent"
    );
}

/// A Service the preview rule pins runs its image with no build and no GitHub token.
#[tokio::test]
async fn a_preview_rules_pinned_service_runs_with_no_build() {
    let fixture = fixture().await;
    let mut rule = fixture.preview_rule();
    let preview = fixture.preview(&rule, "0000aaaa");
    let db = json!({
        "name": "db",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": format!("postgres@sha256:{IMAGE}"), "pull_policy": "missing"}
    });
    rule.preview.as_mut().unwrap().pinned = vec![ployz_core::authority::PinnedService {
        name: ServiceName::parse("db").unwrap(),
        image: format!("postgres@sha256:{IMAGE}"),
        template: ployz_core::authority::preview_template(&requested(&db), &preview, true).unwrap(),
    }];
    let pinned = |claim: Option<BuildClaim>| RuleProof {
        rule: Signed::sign(&rule, &fixture.signer).unwrap(),
        evidence: RuleEvidence::Pinned,
        claim,
        reader: None,
    };
    let fixture = &fixture;
    let deploy = |spec: &Value, proof: RuleProof| {
        let want = want_in(preview.as_str(), "service_container", "d1", spec);
        async move { fixture.deploy(want, &proof, commit(), now()).await }
    };
    deploy(&db, pinned(None)).await.unwrap();
    assert_eq!(refused(deploy(&spec(), pinned(None)).await), "a Service");
    let claim = fixture.built(&rule, fixture.attest());
    assert_eq!(refused(deploy(&db, pinned(Some(claim))).await), "a stage");
}

/// A fork's commit a person approved for one preview creates that preview's first
/// Container online, though the run built on another commit and the branch head is a
/// third, then again from the verified build through the admission every create runs. In any
/// other preview it creates nothing, online or not, and without the approval it creates
/// nothing at all.
#[tokio::test]
async fn an_approved_fork_commit_creates_only_in_its_own_preview() {
    let fixture = fixture().await;
    let rule = fixture.preview_rule();
    let [preview, other] = ["0000aaaa", "0000bbbb"].map(|nonce| fixture.preview(&rule, nonce));
    let claim = BuildClaim {
        commit: fork(),
        authority: fixture.approved(&fixture.approval(&rule, &preview)),
        ..fixture.built(&rule, fixture.attest())
    };
    let online = fixture.proof(&rule, &claim, token_for(&claim, "fork"));
    let create = |namespace: &Namespace, key: &str| {
        want_in(namespace.as_str(), "service_container", key, &spec())
    };
    assert_eq!(
        refused(
            fixture
                .deploy(create(&other, "o1"), &online, commit(), now())
                .await
        ),
        "a commit approval"
    );
    let verified = fixture.issued(create(&preview, "k1"), &online).await;
    let offline = Fixture::offline(&online, verified);
    let admitted = fixture
        .machine
        .admit_spec(&create(&preview, "k2"), Some(&offline), &[], Admit::Record)
        .await
        .unwrap()
        .expect("a new Container's admission");
    assert!(
        matches!(admitted.by(), AdmittedBy::Rule { .. }),
        "{admitted:?}"
    );
    assert_eq!(
        refused(
            fixture
                .deploy(create(&other, "o2"), &offline, commit(), now())
                .await
        ),
        "a commit approval",
        "a verified build stands only in the approved preview"
    );

    let unapproved = BuildClaim {
        authority: CommitAuthority::Head,
        ..claim
    };
    let head = fixture.proof(&rule, &unapproved, token_for(&unapproved, "head"));
    assert_eq!(
        refused(
            fixture
                .deploy(create(&preview, "h1"), &head, commit(), now())
                .await
        ),
        "a commit"
    );
}

/// An approval carrying more signatures than one admission may check is refused before
/// the Machine verifies past that limit, offline as online.
#[tokio::test]
async fn an_approval_is_charged_for_every_signature_it_carries() {
    let fixture = fixture().await;
    let rule = fixture.preview_rule();
    let preview = fixture.preview(&rule, "0000aaaa");
    let CommitAuthority::Approved(mut approval) =
        fixture.approved(&fixture.approval(&rule, &preview))
    else {
        unreachable!("an approved authority")
    };
    let honest = BuildClaim {
        commit: fork(),
        authority: CommitAuthority::Approved(approval.clone()),
        ..fixture.built(&rule, fixture.attest())
    };
    let verified = fixture
        .issued(
            want_in(preview.as_str(), "service_container", "k1", &spec()),
            &fixture.proof(&rule, &honest, token_for(&honest, "fork")),
        )
        .await;
    let signature = approval.signatures[0].clone();
    approval.signatures = vec![signature; 8];
    let padded = BuildClaim {
        authority: CommitAuthority::Approved(approval),
        ..honest
    };
    let offline = Fixture::offline(
        &fixture.proof(&rule, &padded, token_for(&padded, "fork")),
        verified,
    );
    let result = fixture
        .deploy(
            want_in(preview.as_str(), "service_container", "k2", &spec()),
            &offline,
            commit(),
            now(),
        )
        .await;
    assert!(
        matches!(
            result,
            Err(Error::RuleDeployRefused(RuleDeployRefusal::Rule(
                AuthorityRefusal::Overspent
            )))
        ),
        "{result:?}"
    );
}

/// The image ID a registry pull places, which differs from the manifest digest it named.
const PLACED: &str = "5555555555555555555555555555555555555555555555555555555555555555";

fn registry_spec(service: &str, digest: &str) -> Value {
    let mut spec = spec();
    spec["name"] = json!(service);
    spec["container"]["image"] = json!(format!("ghcr.io/acme/web@sha256:{digest}"));
    spec
}

fn placed() -> ployz_core::ImageDigest {
    ployz_core::ImageDigest::parse(format!("sha256:{PLACED}")).unwrap()
}

/// A registry that serves `answered` under every digest, or the digest asked for, and
/// places [`PLACED`]. A newer rule in `landing` lands on the Machine while it pulls.
#[derive(Default)]
struct FixedRegistry<'a> {
    answered: Option<String>,
    landing: Option<(&'a Fixture, ployz_core::authority::AutoDeployRule)>,
    pulled: std::sync::Mutex<Vec<String>>,
}

impl Registry for FixedRegistry<'_> {
    async fn pull(
        &self,
        pin: &ployz_core::authority::RegistryPin,
        _login: Option<&ployz_core::SealedLogin>,
    ) -> Result<ployz_core::ImageDigest, Error> {
        self.pulled.lock().unwrap().push(pin.reference());
        if let Some((fixture, newer)) = &self.landing {
            fixture
                .machine
                .approvals
                .mark_rule(newer, Admit::Record, |refusal| {
                    Error::RuleDeployRefused(RuleDeployRefusal::Rule(refusal))
                })
                .await
                .unwrap();
        }
        match &self.answered {
            Some(answered) => Err(pull_refused(
                crate::docker_image::RegistryPull::OtherDigest {
                    answered: answered.clone(),
                },
            )),
            None => Ok(placed()),
        }
    }
}

impl Fixture {
    /// The fixture's rule at `generation` as a registry rule for `ghcr.io/acme/web`,
    /// approving `services`' settings.
    fn registry_rule(
        &self,
        generation: u64,
        services: &[&str],
    ) -> ployz_core::authority::AutoDeployRule {
        let mut rule = self.deploy_rule(generation);
        rule.source =
            ployz_core::authority::RuleSource::Registry(ployz_core::authority::RegistrySource {
                host: "ghcr.io".to_owned(),
                repository: "acme/web".to_owned(),
            });
        rule.services = services
            .iter()
            .map(|name| ployz_core::authority::RuleService {
                name: ServiceName::parse(*name).unwrap(),
                template: ployz_core::authority::rule::template(
                    &requested(&registry_spec(name, IMAGE)),
                    &Namespace::parse("app").unwrap(),
                )
                .unwrap(),
                policy: None,
                secrets: None,
                seeded: None,
                image_from: None,
            })
            .collect();
        rule
    }

    fn registry_proof(&self, rule: &ployz_core::authority::AutoDeployRule) -> RuleProof {
        RuleProof {
            rule: Signed::sign(rule, &self.signer).unwrap(),
            evidence: RuleEvidence::Registry,
            claim: None,
            reader: None,
        }
    }

    async fn pull_deploy(
        &self,
        want: &ContainerWant,
        proof: &RuleProof,
        registry: &FixedRegistry<'_>,
    ) -> Result<RuleAdmitted, Error> {
        self.machine
            .admit_rule_deploy(
                want,
                proof,
                (&github(commit()), registry),
                now(),
                &mut Budget::default(),
                Admit::Record,
            )
            .await
    }

    /// Admit `service`'s hook for image `digest` in slot `key` under `proof`, and take
    /// its place, as its create does.
    async fn registry_hook(
        &self,
        (service, digest): (&str, &str),
        key: &str,
        proof: &RuleProof,
    ) -> Result<(), Error> {
        let mut want = want("pre_deploy_hook", key, &registry_spec(service, digest));
        if let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &mut want
        {
            new.slot.service = ServiceName::parse(service).unwrap();
        }
        self.pull_deploy(&want, proof, &FixedRegistry::default())
            .await?
            .hook
            .expect("a hook's admission names its place")
            .take(&self.machine.approvals)
            .await
    }
}

fn refused_admission(result: Result<RuleAdmitted, Error>) -> String {
    refused(result.map(drop))
}

// Catches a registry rule's Container created, adopted or started from whatever image
// this Server holds under the name, rather than the one its own pull placed.
#[tokio::test]
async fn a_registry_rule_runs_the_image_its_own_pull_placed() {
    let fixture = fixture().await;
    let rule = fixture.registry_rule(3, &["web"]);
    let proof = fixture.registry_proof(&rule);
    let registry = FixedRegistry::default();
    let admitted = fixture
        .pull_deploy(
            &want("service_container", "k1", &registry_spec("web", IMAGE)),
            &proof,
            &registry,
        )
        .await
        .unwrap();
    assert_eq!(admitted.pin, Some(placed()));
    assert_eq!(
        *registry.pulled.lock().unwrap(),
        [format!("ghcr.io/acme/web@sha256:{IMAGE}")],
        "the Server pulls the exact digest, never a tag"
    );
    assert!(admitted.hook.is_none() && admitted.verified.is_none());
}

#[tokio::test]
async fn a_check_without_pull_of_a_registry_rule_pulls_nothing() {
    let fixture = fixture().await;
    let proof = fixture.registry_proof(&fixture.registry_rule(3, &["web"]));
    let registry = FixedRegistry::default();
    let probed = fixture
        .machine
        .admit_rule_deploy(
            &want("service_container", "k1", &registry_spec("web", IMAGE)),
            &proof,
            (&github(commit()), &registry),
            now(),
            &mut Budget::default(),
            Admit::CheckWithoutPull,
        )
        .await;
    assert!(probed.is_ok(), "{probed:?}");
    assert!(registry.pulled.lock().unwrap().is_empty());
}

// Catches a caller's pin naming a local image under the same repository spelling winning
// over the Server's own pull.
#[tokio::test]
async fn a_caller_pin_that_names_other_content_is_refused() {
    let fixture = fixture().await;
    let proof = fixture.registry_proof(&fixture.registry_rule(3, &["web"]));
    let mut local = want("service_container", "k1", &registry_spec("web", IMAGE));
    let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = &mut local
    else {
        unreachable!()
    };
    new.image_id =
        Some(ployz_core::ImageDigest::parse(format!("sha256:{}", "6".repeat(64))).unwrap());
    assert_eq!(
        refused_admission(
            fixture
                .pull_deploy(&local, &proof, &FixedRegistry::default())
                .await
        ),
        MismatchField::Image.to_string()
    );
    new_pin(&mut local, placed());
    fixture
        .pull_deploy(&local, &proof, &FixedRegistry::default())
        .await
        .unwrap();
}

fn new_pin(want: &mut ContainerWant, pin: ployz_core::ImageDigest) {
    let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = want
    else {
        unreachable!()
    };
    new.image_id = Some(pin);
}

#[tokio::test]
async fn a_registry_that_serves_other_content_under_the_digest_is_refused() {
    let fixture = fixture().await;
    let proof = fixture.registry_proof(&fixture.registry_rule(3, &["web"]));
    let registry = FixedRegistry {
        answered: Some(format!("sha256:{}", "7".repeat(64))),
        ..FixedRegistry::default()
    };
    assert_eq!(
        refused_admission(
            fixture
                .pull_deploy(
                    &want("service_container", "k1", &registry_spec("web", IMAGE)),
                    &proof,
                    &registry,
                )
                .await
        ),
        MismatchField::RegistryDigest.to_string()
    );
}

// Catches an approval turned off or changed while the registry answered still deploying
// the image it was pulling.
#[tokio::test]
async fn a_newer_generation_landing_during_the_pull_refuses_the_older_one() {
    let fixture = fixture().await;
    let proof = fixture.registry_proof(&fixture.registry_rule(3, &["web"]));
    let registry = FixedRegistry {
        landing: Some((&fixture, fixture.registry_rule(4, &["web"]))),
        ..FixedRegistry::default()
    };
    assert_eq!(
        refused_admission(
            fixture
                .pull_deploy(
                    &want("service_container", "k1", &registry_spec("web", IMAGE)),
                    &proof,
                    &registry,
                )
                .await
        ),
        "a generation"
    );
}

// Catches a registry rule's hook running twice for one image under one approval, or
// one Service's run standing in for another's on the same image.
#[tokio::test]
async fn a_registry_hook_runs_once_per_service_image_and_generation() {
    const OTHER: &str = "8888888888888888888888888888888888888888888888888888888888888888";
    let fixture = fixture().await;
    let proof = fixture.registry_proof(&fixture.registry_rule(3, &["api", "web"]));
    let hook_run = MismatchField::HookRun.to_string();
    fixture
        .registry_hook(("web", IMAGE), "k1", &proof)
        .await
        .unwrap();
    // A retry of the same slot adopts the hook that ran.
    fixture
        .registry_hook(("web", IMAGE), "k1", &proof)
        .await
        .unwrap();
    assert_eq!(
        refused(fixture.registry_hook(("web", IMAGE), "k2", &proof).await),
        hook_run
    );
    // Another Service on the same digest runs its own hook.
    fixture
        .registry_hook(("api", IMAGE), "k3", &proof)
        .await
        .unwrap();
    // Another image runs once, and moving back does not run the first image again.
    fixture
        .registry_hook(("web", OTHER), "k4", &proof)
        .await
        .unwrap();
    assert_eq!(
        refused(fixture.registry_hook(("web", IMAGE), "k5", &proof).await),
        hook_run
    );
    // A slot whose hook was made is never made again, once its Container is gone.
    assert!(!fixture.machine.approvals.hook_made("k1").await.unwrap());
    fixture
        .machine
        .approvals
        .mark_hook_made("k1")
        .await
        .unwrap();
    assert!(fixture.machine.approvals.hook_made("k1").await.unwrap());
    // A newer approval runs the image's hook once more.
    let newer = fixture.registry_proof(&fixture.registry_rule(4, &["api", "web"]));
    fixture
        .registry_hook(("web", IMAGE), "k6", &newer)
        .await
        .unwrap();
    assert_eq!(
        refused(fixture.registry_hook(("web", IMAGE), "k6", &proof).await),
        "a generation"
    );
}

// Catches a GitHub rule's proof admitting a registry pull, and the reverse.
#[tokio::test]
async fn a_proof_of_one_source_admits_nothing_under_the_other() {
    let fixture = fixture().await;
    let github_rule = fixture.deploy_rule(3);
    let registry = fixture.registry_proof(&github_rule);
    let source = MismatchField::RuleSource.to_string();
    assert_eq!(
        refused_admission(
            fixture
                .pull_deploy(
                    &want("service_container", "k1", &spec()),
                    &registry,
                    &FixedRegistry::default(),
                )
                .await
        ),
        source
    );
    // A rule's source never changes under its ID, so the other half runs on a fresh
    // Machine.
    let fixture = super::super::rule_grant::tests::fixture().await;
    let rule = fixture.registry_rule(3, &["web"]);
    let claim = fixture.built(&rule, fixture.attest());
    let online = fixture.proof(&rule, &claim, token_for(&claim, "swap"));
    assert_eq!(
        refused_admission(
            fixture
                .pull_deploy(
                    &want("service_container", "k1", &registry_spec("web", IMAGE)),
                    &online,
                    &FixedRegistry::default(),
                )
                .await
        ),
        source
    );
}

// Catches a rule switched to another repository on Automatic deploys leaving the
// repository before it approved on a Server that took the switch.
#[tokio::test]
async fn switching_a_registry_rule_to_another_repository_ends_the_one_before() {
    let fixture = fixture().await;
    let web = fixture.registry_rule(3, &["web"]);
    let proof = fixture.registry_proof(&web);
    let deploy = |key| want("service_container", key, &registry_spec("web", IMAGE));
    fixture
        .pull_deploy(&deploy("k1"), &proof, &FixedRegistry::default())
        .await
        .unwrap();
    let mut api = fixture.registry_rule(4, &["web"]);
    api.source =
        ployz_core::authority::RuleSource::Registry(ployz_core::authority::RegistrySource {
            host: "ghcr.io".to_owned(),
            repository: "acme/api".to_owned(),
        });
    fixture
        .machine
        .approvals
        .mark_rule(&api, Admit::Record, |refusal| {
            Error::RuleDeployRefused(RuleDeployRefusal::Rule(refusal))
        })
        .await
        .expect("a newer generation may move a registry rule to another repository");
    assert_eq!(
        refused_admission(
            fixture
                .pull_deploy(&deploy("k2"), &proof, &FixedRegistry::default())
                .await
        ),
        "a generation"
    );
}

fn worker_spec() -> Value {
    let mut worker = spec();
    worker["name"] = json!("worker");
    worker
}

impl Fixture {
    async fn picking_rule(&self) -> (ployz_core::authority::AutoDeployRule, Signer) {
        let mut rule = self.deploy_rule(3);
        let mut worker = rule.services[0].clone();
        worker.name = ServiceName::parse("worker").unwrap();
        worker.policy = None;
        worker.secrets = None;
        worker.image_from = Some(ServiceName::parse("web").unwrap());
        worker.template = ployz_core::authority::rule::template(
            &requested(&worker_spec()),
            &Namespace::parse("app").unwrap(),
        )
        .unwrap();
        rule.services.push(worker);
        let picker = Signer::from_seed(&[0x5c; 32]);
        let device = DeviceKey::from(picker.public());
        self.machine
            .owner
            .mutate(move |store| {
                store.approve_device(device).unwrap();
            })
            .await
            .unwrap();
        (rule, picker)
    }

    fn picked_build(
        &self,
        rule: &ployz_core::authority::AutoDeployRule,
        picker: &Signer,
        run: &[&str],
    ) -> BuildClaim {
        self.picked_at(rule, picker, run, now())
    }

    fn picked_at(
        &self,
        rule: &ployz_core::authority::AutoDeployRule,
        picker: &Signer,
        run: &[&str],
        issued_at: Timestamp,
    ) -> BuildClaim {
        let pick = ployz_core::authority::SelectedCommit {
            issued_at,
            run_services: run
                .iter()
                .map(|name| ServiceName::parse(*name).unwrap())
                .collect(),
            signer: ployz_core::authority::SignerKey::Device(picker.public().into()),
            ..self.pick(rule, fork())
        };
        let authority = CommitAuthority::Selected(Signed::sign(&pick, picker).unwrap());
        BuildClaim {
            commit: fork(),
            policy: ployz_core::authority::PolicyDigest::of(
                &rule
                    .build_policy(&pick.builder_service, &authority)
                    .unwrap(),
            )
            .unwrap(),
            authority,
            ..self.built(rule, self.attest())
        }
    }
}

fn slot_service(mut want: ContainerWant, service: &str) -> ContainerWant {
    if let ContainerWant::Running {
        container: RunTarget::New(new),
        ..
    } = &mut want
    {
        new.slot.service = ServiceName::parse(service).unwrap();
    }
    want
}

#[tokio::test]
async fn a_picked_commit_runs_only_for_the_services_it_names() {
    let fixture = fixture().await;
    let (rule, picker) = fixture.picking_rule().await;
    let claim = fixture.picked_build(&rule, &picker, &["web"]);
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "picked"));
    let verified = fixture
        .issued(want("service_container", "k1", &spec()), &proof)
        .await;
    fixture
        .deploy(
            want("service_container", "k2", &spec()),
            &Fixture::offline(&proof, verified),
            moved(),
            after_expiry(),
        )
        .await
        .unwrap();
    assert_eq!(
        refused(
            fixture
                .deploy(
                    slot_service(want("service_container", "k3", &worker_spec()), "worker"),
                    &Fixture::offline(&proof, verified),
                    moved(),
                    after_expiry(),
                )
                .await
        ),
        "a picked commit",
        "a consumer the person left out"
    );

    let both = fixture.picked_build(&rule, &picker, &["web", "worker"]);
    let proof = fixture.proof(&rule, &both, token_for(&both, "both"));
    fixture
        .deploy(
            slot_service(want("service_container", "k4", &worker_spec()), "worker"),
            &proof,
            moved(),
            now(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_pick_stops_standing_once_its_signer_is_removed() {
    let fixture = fixture().await;
    let (rule, picker) = fixture.picking_rule().await;
    let claim = fixture.picked_build(&rule, &picker, &["web"]);
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "kept"));
    let admitted = fixture
        .machine
        .admit_rule_deploy(
            &want("service_container", "k1", &spec()),
            &proof,
            (&github(moved()), &NoRegistry),
            now(),
            &mut Budget::default(),
            Admit::Record,
        )
        .await
        .unwrap();
    let standing = fixture.machine.standing();
    assert_eq!(
        standing
            .admits(&admitted.by, Error::ApprovalRecord)
            .await
            .unwrap(),
        Ok(())
    );
    let code = DeviceKey::from(picker.public()).code();
    fixture
        .machine
        .owner
        .mutate(move |store| {
            store
                .remove_by_code(&crate::machine::KeyChangeHeld::for_test(), code)
                .unwrap();
        })
        .await
        .unwrap();
    assert!(
        standing
            .admits(&admitted.by, Error::ApprovalRecord)
            .await
            .unwrap()
            .is_err(),
        "the kept start"
    );
    let verified = admitted.verified.unwrap();
    assert!(
        fixture
            .deploy(
                want("service_container", "k2", &spec()),
                &Fixture::offline(&proof, verified),
                moved(),
                after_expiry(),
            )
            .await
            .is_err(),
        "the create"
    );
}

#[tokio::test]
async fn a_forget_retires_a_pick() {
    let fixture = fixture().await;
    let (mut rule, picker) = fixture.picking_rule().await;
    rule.issued_at = now();
    let claim = fixture.picked_at(
        &rule,
        &picker,
        &["web"],
        Timestamp::from_millis(now().as_millis() - 50_000).unwrap(),
    );
    let proof = fixture.proof(&rule, &claim, token_for(&claim, "floor"));
    let admitted = fixture
        .machine
        .admit_rule_deploy(
            &want("service_container", "k1", &spec()),
            &proof,
            (&github(moved()), &NoRegistry),
            now(),
            &mut Budget::default(),
            Admit::Record,
        )
        .await
        .unwrap();
    let forget = ployz_core::authority::version::Forget {
        service: ployz_core::QualifiedService::parse("app/web").unwrap(),
        signed_at: Timestamp::from_millis(now().as_millis() - 40_000).unwrap(),
    };
    fixture
        .machine
        .approvals
        .raise_floors(fixture.cluster, vec![forget], now())
        .await
        .unwrap();
    let standing = fixture.machine.standing();
    assert!(matches!(
        standing
            .admits(&admitted.by, Error::ApprovalRecord)
            .await
            .unwrap(),
        Err(AuthorityRefusal::Forgotten { .. })
    ));
    let create = fixture
        .deploy(
            want("service_container", "k2", &spec()),
            &proof,
            moved(),
            now(),
        )
        .await;
    assert!(
        matches!(
            create,
            Err(Error::RuleDeployRefused(RuleDeployRefusal::Rule(
                AuthorityRefusal::Forgotten { .. }
            )))
        ),
        "{create:?}"
    );
}

fn build_refused(result: Result<ployz_core::authority::AutoDeployRule, Error>) -> String {
    match result {
        Err(Error::RuleGrantRefused(AuthorityRefusal::Mismatch { field })) => field.to_string(),
        other => panic!("not a rule build refusal: {other:?}"),
    }
}

#[tokio::test]
async fn a_server_builds_a_preview_only_where_its_rule_and_approval_reach() {
    let fixture = fixture().await;
    let rule = fixture.preview_rule();
    let signed = Signed::sign(&rule, &fixture.signer).unwrap();
    let web = ServiceName::parse("web").unwrap();
    let [first, second] = ["0000aaaa", "0000bbbb"].map(|nonce| fixture.preview(&rule, nonce));
    let head = CommitAuthority::Head;
    let machine = &fixture.machine;
    let build = |authority: &CommitAuthority, namespace: &Namespace, commit: CommitSha| {
        let (signed, web, authority, namespace) = (
            signed.clone(),
            web.clone(),
            authority.clone(),
            namespace.clone(),
        );
        async move {
            machine
                .check_rule_build((&signed, &authority), &namespace, (&web, commit), now())
                .await
        }
    };
    build(&head, &first, commit()).await.unwrap();
    assert_eq!(
        build_refused(build(&head, &Namespace::parse("app").unwrap(), commit()).await),
        "a Namespace",
        "a preview rule builds nothing for its Parent"
    );
    let approved = fixture.approved(&fixture.approval(&rule, &first));
    build(&approved, &first, fork()).await.unwrap();
    assert_eq!(
        build_refused(build(&approved, &second, fork()).await),
        "a commit approval"
    );
    assert_eq!(
        build_refused(build(&approved, &first, commit()).await),
        "a commit approval"
    );

    let mut singled = rule.clone();
    singled.generation += 1;
    singled.preview.as_mut().unwrap().pushers = vec![1];
    let singled = Signed::sign(&singled, &fixture.signer).unwrap();
    assert_eq!(
        build_refused(
            fixture
                .machine
                .check_rule_build((&singled, &head), &first, (&web, commit()), now())
                .await
        ),
        "actor_id",
        "a rule naming its pushers builds only where a token names who pushed"
    );
}
