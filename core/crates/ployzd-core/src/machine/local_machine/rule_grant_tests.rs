#![expect(clippy::indexing_slicing, reason = "JSON fixtures")]

use ployz_core::authority::AutoDeployRule;
use std::collections::BTreeMap;

#[cfg(test)]
use crate::management::build_grant::{Mint, Minter};
#[cfg(test)]
use ployz_core::{
    BuildGrantRepository, MintBuildGrantRequest,
    authority::{CommitApproval, PreviewTerms},
};
use ployz_core::{
    DeviceKey, EnvValue, MachineName, Namespace, SealedScope, SealingPublicKey, ServiceName,
    authority::{
        BuildPolicy, PayloadDigest, RuleId, RuleService, Signed, Signer, SignerKey,
        rule::{Builder, GithubSource, PolicyCache, PolicyMethod, RuleEvent, RuleSource, Runner},
    },
};
use serde_json::{Value, json};

use super::*;
use crate::{
    github::test_support::{CLAIMS, TEST_KID, keys_with_test_signer, signed_by_test_signer},
    machine::{LocalMachineStore, RecordOwner},
    sealed_env::test_support::Cluster,
};

pub const BUILDER_SHA: &str = "1234567890abcdef1234567890abcdef12345678";
pub const COMMIT: &str = "54dfcf4a46870fa09f5d5d6c965dd705c1a24e5c";
const MARKER: &str = "marker-sealed-rule-0123";

pub struct Fixture {
    pub machine: LocalMachine,
    pub signer: Signer,
    pub cluster: SealingPublicKey,
    /// The Sealing Key the Machine holds, in a directory of its own.
    pub sealing: Cluster,
    /// The build's one Sealed record: sealing again would change its digest.
    pub record: SealedRecord,
    _data_dir: crate::test_dir::TestDir,
}

pub async fn fixture() -> Fixture {
    let sealing = Cluster::new();
    let data_dir = crate::test_dir::TestDir::new("rule-grant");
    let mut store = LocalMachineStore::open(&data_dir.0).unwrap();
    store
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("local").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                    "192.0.2.1:51820".parse().unwrap(),
                )],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .unwrap();
    // One key for both: the Machine's own and the one its runtime opens values with.
    std::fs::copy(
        sealing.dir.0.join("sealing.key"),
        data_dir.0.join("sealing.key"),
    )
    .unwrap();
    store.set_membership_cluster_for_test(
        crate::sealing_key::SealingKey::load(&data_dir.0)
            .unwrap()
            .unwrap()
            .public_key(),
    );
    let owner = RecordOwner::spawn(store).unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let device = DeviceKey::from(signer.public());
    owner
        .mutate(move |store| {
            store.approve_device(device).unwrap();
            store.approve_passkey(passkey()).unwrap();
            store.trust_members(Vec::new()).unwrap();
        })
        .await
        .unwrap();
    let cluster = crate::sealing_key::SealingKey::load(&data_dir.0)
        .unwrap()
        .unwrap()
        .public_key();
    let env = BTreeMap::from([(
        "NPM_TOKEN".to_owned(),
        EnvValue::Sealed(sealing.seal("NPM_TOKEN", SealedScope::Shared, MARKER)),
    )]);
    let record = sealing.open(env).unwrap().record.unwrap();
    Fixture {
        machine: LocalMachine::new(owner),
        signer,
        cluster,
        sealing,
        record,
        _data_dir: data_dir,
    }
}

#[must_use]
pub fn claims() -> Value {
    serde_json::from_str(CLAIMS).unwrap()
}

#[must_use]
pub fn now() -> Timestamp {
    Timestamp::from_millis(claims()["iat"].as_u64().unwrap() * 1000).unwrap()
}

#[must_use]
pub fn web() -> ServiceName {
    ServiceName::parse("web").unwrap()
}

#[must_use]
pub fn commit() -> CommitSha {
    CommitSha::parse(COMMIT).unwrap()
}

#[must_use]
pub fn policy() -> BuildPolicy {
    BuildPolicy {
        method: PolicyMethod::Dockerfile {
            path: "Dockerfile".to_owned(),
        },
        context: ".".to_owned(),
        target: None,
        args: BTreeMap::new(),
        secrets: ["NPM_TOKEN".to_owned()].into(),
        platforms: ["linux/amd64".to_owned()].into(),
        cache: PolicyCache::Off,
    }
}

#[must_use]
pub fn holder() -> BuildGrantId {
    BuildGrantId::parse(hex::encode([3u8; 32])).unwrap()
}

#[must_use]
pub fn recipient() -> RecipientKey {
    RecipientKey::from_bytes([4; 32])
}

/// A rule over `record` for `cluster`, naming `machine` and signed by `signer`.
#[must_use]
pub fn rule_for(
    cluster: SealingPublicKey,
    machine: ployz_core::MachineId,
    signer: &Signer,
    record: &SealedRecord,
) -> AutoDeployRule {
    AutoDeployRule {
        proposal: None,
        preview: None,
        cluster,
        rule: RuleId::from_bytes([0x11; 16]),
        generation: 3,
        namespace: Namespace::parse("app").unwrap(),
        machines: vec![machine],
        source: RuleSource::Github(GithubSource {
            repository_id: 1_450_985_696,
            owner_id: 354_323_584,
            repository: "Ployz-test/lab-service".to_owned(),
            branch: "main".to_owned(),
            workflow: ".github/workflows/ployz-build.yml".to_owned(),
            events: vec![RuleEvent::Push, RuleEvent::WorkflowDispatch],
            builder: Builder {
                r#ref: format!("Ployz-test/build/.github/workflows/build.yml@{BUILDER_SHA}"),
                sha: CommitSha::parse(BUILDER_SHA).unwrap(),
            },
            runner: Runner::GithubHosted,
        }),
        services: vec![RuleService {
            name: web(),
            template: PayloadDigest::parse(&"ab".repeat(32)).unwrap(),
            policy: Some(policy()),
            secrets: Some(SealedDigest::of(record).unwrap()),
            seeded: None,
            image_from: None,
        }],
        issued_at: Timestamp::from_millis(now().as_millis() - 60_000).unwrap(),
        ended: false,
        signer: SignerKey::Device(signer.public().into()),
    }
}

/// The grant claim a build of [`commit`] under `rule` asks its token for.
#[must_use]
pub fn claim_for(cluster: SealingPublicKey, rule: &AutoDeployRule) -> BuildClaim {
    BuildClaim {
        cluster,
        rule: rule.rule,
        generation: rule.generation,
        service: web(),
        policy: PolicyDigest::of(&policy()).unwrap(),
        commit: commit(),
        authority: CommitAuthority::Head,
        stage: BuildStage::Grant {
            holder: holder(),
            recipient: recipient(),
        },
    }
}

/// A token for `claim`'s audience whose claims the fixture rule approves, spent once as
/// `jti`.
#[must_use]
pub fn token_for(claim: &BuildClaim, jti: &str) -> String {
    let mut claims = claims();
    claims["aud"] = json!(claim.audience().unwrap());
    claims["jti"] = json!(jti);
    claims["event_name"] = json!("push");
    claims["workflow_ref"] =
        json!("Ployz-test/lab-service/.github/workflows/ployz-build.yml@refs/heads/main");
    claims["job_workflow_ref"] = json!(format!(
        "Ployz-test/build/.github/workflows/build.yml@{BUILDER_SHA}"
    ));
    claims["job_workflow_sha"] = json!(BUILDER_SHA);
    claims["sha"] = json!(COMMIT);
    signed_by_test_signer(TEST_KID, &claims)
}

/// What the builder sends for `rule`, signed by `signer`, with `token` as its proof.
#[must_use]
pub fn grant_for(rule: &AutoDeployRule, signer: &Signer, token: String) -> RuleGrant {
    RuleGrant {
        rule: Signed::sign(rule, signer).unwrap(),
        proof: GithubToken::new(token),
        service: web(),
        commit: commit(),
        authority: CommitAuthority::Head,
        recipient: recipient(),
        reader: None,
    }
}

/// A fork's commit: no branch of the repository holds it, and the run GitHub started
/// for Cloud's dispatch checked out another.
#[must_use]
pub fn fork() -> CommitSha {
    CommitSha::parse(&"f".repeat(40)).unwrap()
}

/// GitHub as the fixture tokens expect it, with the branch at `head`.
#[must_use]
pub fn github(head: CommitSha) -> FixedGithub {
    FixedGithub {
        keys: keys_with_test_signer(),
        head,
        now: now(),
    }
}

#[cfg(test)]
impl Fixture {
    fn record(&self) -> SealedRecord {
        self.record.clone()
    }

    fn rule(&self) -> AutoDeployRule {
        rule_for(
            self.cluster,
            self.machine.record().id(),
            &self.signer,
            &self.record,
        )
    }

    fn claim(&self, rule: &AutoDeployRule) -> BuildClaim {
        claim_for(self.cluster, rule)
    }

    fn token(&self, claim: &BuildClaim, jti: &str) -> String {
        token_for(claim, jti)
    }

    fn grant(&self, rule: &AutoDeployRule, token: String) -> RuleGrant {
        grant_for(rule, &self.signer, token)
    }

    async fn admit(
        &self,
        grant: &RuleGrant,
        holder: &BuildGrantId,
        sealed: Option<&SealedRecord>,
        head: CommitSha,
    ) -> Result<AdmittedRule, Error> {
        self.machine
            .admit_rule_grant(grant, Some(holder), sealed, &github(head), now())
            .await
    }

    /// Admit the fixture's valid grant with `change` applied to the rule, the claim the
    /// token names, and the grant the builder sends.
    async fn admit_changed(
        &self,
        jti: &str,
        change: impl FnOnce(&mut AutoDeployRule, &mut BuildClaim, &mut RuleGrant),
    ) -> Result<AdmittedRule, Error> {
        let mut rule = self.rule();
        let mut claim = self.claim(&rule);
        let mut grant = self.grant(&rule, String::new());
        change(&mut rule, &mut claim, &mut grant);
        grant.proof = GithubToken::new(self.token(&claim, jti));
        grant.rule = Signed::sign(&rule, &self.signer).unwrap();
        self.admit(&grant, &holder(), Some(&self.record()), commit())
            .await
    }
}

#[cfg(test)]
impl Fixture {
    /// The preview `nonce` of `rule` on this Server.
    #[must_use]
    pub fn preview_of(&self, rule: &AutoDeployRule, nonce: &str) -> Namespace {
        let home = ployz_core::PreviewHome::of(&self.machine.record().id());
        Namespace::parse(format!(
            "pv-{}-{home}-{nonce}",
            &rule.rule.to_string()[..16]
        ))
        .unwrap()
    }

    /// The fixture Device's approval of [`fork`] for `preview` under `rule`.
    #[must_use]
    pub fn approval(&self, rule: &AutoDeployRule, preview: &Namespace) -> CommitApproval {
        CommitApproval {
            cluster: self.cluster,
            rule: rule.rule,
            generation: rule.generation,
            repository_id: rule.source.github().unwrap().repository_id,
            commit: fork(),
            namespace: preview.clone(),
            issued_at: now(),
            signer: SignerKey::Device(self.signer.public().into()),
        }
    }

    #[must_use]
    pub fn approved(&self, approval: &CommitApproval) -> CommitAuthority {
        CommitAuthority::Approved(Signed::sign(approval, &self.signer).unwrap())
    }
}

/// `rule` as a preview rule whose pushers leave out the fixture token's actor.
#[cfg(test)]
fn previewing(rule: &mut AutoDeployRule) {
    github_mut(rule).branch = String::new();
    rule.preview = Some(PreviewTerms {
        parent: uuid::Uuid::nil(),
        pushers: vec![1],
        pinned: Vec::new(),
    });
}

#[track_caller]
#[cfg(test)]
fn refused(result: Result<AdmittedRule, Error>, field: &str) {
    match result {
        Err(Error::RuleGrantRefused(AuthorityRefusal::Mismatch { field: named })) => {
            assert_eq!(named.text(), field);
        }
        other => panic!("expected a refusal naming {field}, got {other:?}"),
    }
}

#[tokio::test]
async fn a_valid_token_mints_and_its_secrets_open_only_for_the_build() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let claim = fixture.claim(&rule);
    let grant = fixture.grant(&rule, fixture.token(&claim, "valid"));
    let admitted = fixture
        .admit(&grant, &holder(), Some(&fixture.record()), commit())
        .await
        .unwrap();
    assert_eq!(admitted.audience, claim.audience().unwrap());
    assert_eq!(admitted.commit, commit());
    let mint = Mint::check_admitted(
        MintBuildGrantRequest {
            repository: BuildGrantRepository::parse("ployz-build/web").unwrap(),
            holder: Some(holder()),
            sealed: Some(fixture.record()),
            rule: Some(grant),
        },
        Some(&fixture.sealing.store()),
        Minter::Rule(admitted),
    );
    assert!(mint.is_ok(), "{:?}", mint.err());
}

/// GitHub as [`github`] answers it, while a forget of `app/web` reaches the Machine as it
/// waits for the branch head.
#[cfg(test)]
struct ForgetDuringWait<'a> {
    github: FixedGithub,
    machine: &'a LocalMachine,
    cluster: SealingPublicKey,
}

#[cfg(test)]
impl Github for ForgetDuringWait<'_> {
    async fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<GithubClaims, crate::github::oidc::TokenRefusal> {
        self.github.verify(token, now).await
    }

    async fn claims(
        &self,
        rule: &AutoDeployRule,
        token: &str,
        authority: &ployz_core::authority::CommitAuthority,
        now: Timestamp,
    ) -> Result<GithubClaims, ProofRefusal> {
        self.github.claims(rule, token, authority, now).await
    }

    async fn head(
        &self,
        repository_id: u64,
        branch: &str,
        reader: Option<&GithubToken>,
    ) -> Result<ployz_core::BranchHead, HeadError> {
        let forget = ployz_core::authority::version::Forget {
            service: ployz_core::QualifiedService::parse("app/web").unwrap(),
            signed_at: now(),
        };
        self.machine
            .approvals
            .raise_floors(self.cluster, vec![forget], now())
            .await
            .unwrap();
        self.github.head(repository_id, branch, reader).await
    }
}

#[tokio::test]
async fn a_forget_acknowledged_while_github_answers_refuses_the_grant() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let grant = fixture.grant(&rule, fixture.token(&fixture.claim(&rule), "forgotten"));
    let github = ForgetDuringWait {
        github: github(commit()),
        machine: &fixture.machine,
        cluster: fixture.cluster,
    };
    let admitted = fixture
        .machine
        .admit_rule_grant(
            &grant,
            Some(&holder()),
            Some(&fixture.record()),
            &github,
            now(),
        )
        .await;
    assert!(
        matches!(
            admitted,
            Err(Error::RuleGrantRefused(AuthorityRefusal::Forgotten { .. }))
        ),
        "{admitted:?}"
    );
}

#[tokio::test]
async fn a_grant_token_is_spent_once() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let grant = fixture.grant(&rule, fixture.token(&fixture.claim(&rule), "once"));
    let record = fixture.record();
    fixture
        .admit(&grant, &holder(), Some(&record), commit())
        .await
        .unwrap();
    let again = fixture
        .admit(&grant, &holder(), Some(&record), commit())
        .await;
    assert!(
        matches!(
            again,
            Err(Error::RuleGrantRefused(AuthorityRefusal::ProofReplayed))
        ),
        "{again:?}"
    );
}

#[tokio::test]
async fn another_holder_in_the_audience_is_refused() {
    let fixture = fixture().await;
    let result = fixture
        .admit_changed("holder", |_, claim, _| {
            claim.stage = BuildStage::Grant {
                holder: BuildGrantId::parse(hex::encode([5u8; 32])).unwrap(),
                recipient: recipient(),
            };
        })
        .await;
    refused(result, "an audience");
}

#[tokio::test]
async fn another_recipient_is_refused() {
    let fixture = fixture().await;
    let result = fixture
        .admit_changed("recipient", |_, _, grant| {
            grant.recipient = RecipientKey::from_bytes([6; 32]);
        })
        .await;
    refused(result, "an audience");
}

#[tokio::test]
async fn another_policy_in_the_audience_is_refused() {
    let fixture = fixture().await;
    let result = fixture
        .admit_changed("policy", |_, claim, _| {
            let mut policy = policy();
            policy.args.insert("EXTRA".to_owned(), "1".to_owned());
            claim.policy = PolicyDigest::of(&policy).unwrap();
        })
        .await;
    refused(result, "an audience");
}

#[tokio::test]
async fn a_sealed_record_the_rule_does_not_name_is_refused() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let grant = fixture.grant(&rule, fixture.token(&fixture.claim(&rule), "sealed"));
    let other = BTreeMap::from([(
        "NPM_TOKEN".to_owned(),
        EnvValue::Sealed(
            fixture
                .sealing
                .seal("NPM_TOKEN", SealedScope::Shared, "another"),
        ),
    )]);
    let other = fixture.sealing.open(other).unwrap().record.unwrap();
    refused(
        fixture
            .admit(&grant, &holder(), Some(&other), commit())
            .await,
        "the Sealed values",
    );
    refused(
        fixture.admit(&grant, &holder(), None, commit()).await,
        "the Sealed values",
    );
}

#[tokio::test]
async fn a_generation_below_the_highest_seen_is_refused() {
    let fixture = fixture().await;
    fixture
        .admit_changed("gen-4", |rule, claim, _| {
            rule.generation = 4;
            claim.generation = 4;
        })
        .await
        .unwrap();
    let result = fixture.admit_changed("gen-3", |_, _, _| {}).await;
    refused(result, "a generation");
}

#[tokio::test]
async fn an_ended_generation_refuses_every_generation_below_it() {
    let fixture = fixture().await;
    let ended = fixture
        .admit_changed("gen-4-ended", |rule, claim, _| {
            rule.generation = 4;
            claim.generation = 4;
            rule.ended = true;
        })
        .await;
    refused(ended, "an ended rule");
    let older = fixture.admit_changed("gen-3", |_, _, _| {}).await;
    refused(older, "a generation");
}

#[tokio::test]
async fn a_machine_the_rule_does_not_name_is_refused() {
    let fixture = fixture().await;
    let result = fixture
        .admit_changed("machine", |rule, _, _| {
            rule.machines = vec![ployz_core::MachineId::parse("1".repeat(32)).unwrap()];
        })
        .await;
    refused(result, "a Machine");
}

#[tokio::test]
async fn a_head_that_moved_is_refused() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let grant = fixture.grant(&rule, fixture.token(&fixture.claim(&rule), "head"));
    let newer = CommitSha::parse(&"9".repeat(40)).unwrap();
    refused(
        fixture
            .admit(&grant, &holder(), Some(&fixture.record()), newer)
            .await,
        "a commit",
    );
}

#[tokio::test]
async fn a_commit_other_than_the_one_github_ran_is_refused_under_head() {
    let fixture = fixture().await;
    let fork = CommitSha::parse(&"7".repeat(40)).unwrap();
    let result = fixture
        .admit_changed("commit-input", |_, claim, grant| {
            claim.commit = fork;
            grant.commit = fork;
        })
        .await;
    refused(result, "a commit");
}

#[tokio::test]
async fn a_rule_signed_by_a_key_this_machine_does_not_trust_is_refused() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let mut grant = fixture.grant(&rule, fixture.token(&fixture.claim(&rule), "untrusted"));
    let stranger = Signer::from_seed(&[9; 32]);
    let mut stranger_rule = rule;
    stranger_rule.signer = SignerKey::Device(stranger.public().into());
    grant.rule = Signed::sign(&stranger_rule, &stranger).unwrap();
    let result = fixture
        .admit(&grant, &holder(), Some(&fixture.record()), commit())
        .await;
    assert!(
        matches!(result, Err(Error::RuleGrantRefused(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_token_for_another_branch_is_refused_naming_ref() {
    let fixture = fixture().await;
    let rule = fixture.rule();
    let mut claims = claims();
    claims["aud"] = json!(fixture.claim(&rule).audience().unwrap());
    claims["jti"] = json!("attacker");
    claims["event_name"] = json!("workflow_dispatch");
    claims["ref"] = json!("refs/heads/attacker");
    let grant = fixture.grant(&rule, signed_by_test_signer(TEST_KID, &claims));
    let result = fixture
        .admit(&grant, &holder(), Some(&fixture.record()), commit())
        .await;
    assert!(
        matches!(
            result,
            Err(Error::RuleProofRefused(ProofRefusal::Claim(
                AuthorityRefusal::Mismatch {
                    field: MismatchField::ClaimRef
                }
            )))
        ),
        "{result:?}"
    );
}

/// The passkey the fixture Machine trusts: an EdDSA authenticator on `ployz.cloud`.
#[must_use]
pub fn passkey() -> ployz_core::authority::TrustedPasskey {
    use ployz_core::authority::{
        Passkey, PasskeyAccount, PasskeyApprover, PasskeyPublicKey, TrustedPasskey,
        trusted_key::{Base64Url, PasskeyAlgorithm, RelyingParty},
    };
    let key = ed25519_dalek::SigningKey::from_bytes(&[5; 32]).verifying_key();
    TrustedPasskey {
        passkey: Passkey {
            credential_id: Base64Url::new(vec![5, 1, 2, 3]).try_into().unwrap(),
            public_key: PasskeyPublicKey::parse(PasskeyAlgorithm::Eddsa, key.as_bytes()).unwrap(),
            account: PasskeyAccount::parse("ada@example.com").unwrap(),
            relying_party: RelyingParty::of(&"https://ployz.cloud".parse().unwrap()).unwrap(),
        },
        approved_by: PasskeyApprover::Server,
    }
}

#[must_use]
pub fn answer(challenge: &[u8]) -> ployz_core::authority::PasskeyAssertion {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::Signer as _;
    use ployz_core::authority::{PasskeyAssertion, trusted_key::Base64Url};
    use sha2::{Digest as _, Sha256};

    let client_data = json!({
        "type": "webauthn.get",
        "challenge": URL_SAFE_NO_PAD.encode(challenge),
        "origin": "https://ployz.cloud",
    })
    .to_string()
    .into_bytes();
    let mut authenticator_data = Sha256::digest(b"ployz.cloud").to_vec();
    authenticator_data.extend_from_slice(&[0x01, 0, 0, 0, 1]);
    let mut answered = authenticator_data.clone();
    answered.extend_from_slice(&Sha256::digest(&client_data));
    let authenticator = ed25519_dalek::SigningKey::from_bytes(&[5; 32]);
    PasskeyAssertion {
        credential_id: Base64Url::new(vec![5, 1, 2, 3]).try_into().unwrap(),
        authenticator_data: Base64Url::new(authenticator_data),
        client_data_json: Base64Url::new(client_data),
        signature: Base64Url::new(authenticator.sign(&answered).to_bytes().to_vec()),
    }
}

#[tokio::test]
async fn a_rule_a_passkey_answered_with_its_own_prompt_mints() {
    let fixture = fixture().await;
    let rule = AutoDeployRule {
        proposal: None,
        preview: None,
        signer: SignerKey::Passkey(ployz_core::authority::OwnPrompt::Passkey),
        ..fixture.rule()
    };
    let claim = fixture.claim(&rule);
    let mut grant = fixture.grant(&rule, fixture.token(&claim, "passkey"));
    let unsigned = Signed::unsigned(&rule).unwrap();
    let assertion = answer(&unsigned.challenge());
    grant.rule = unsigned.answered(assertion);
    let admitted = fixture
        .admit(&grant, &holder(), Some(&fixture.record()), commit())
        .await;
    assert!(admitted.is_ok(), "{:?}", admitted.err());
}

/// A preview rule's build runs with the Actions cache off whatever its policy says, and the
/// grant binds that: a builder Cloud told the rule is no preview's digests the cache on,
/// and gets no grant, so no secrets and no build.
#[tokio::test]
async fn a_preview_rules_grant_binds_its_cache_off() {
    let fixture = fixture().await;
    let cached = |rule: &mut AutoDeployRule| {
        previewing(rule);
        rule.preview.as_mut().unwrap().pushers = Vec::new();
        rule.services[0].policy.as_mut().unwrap().cache = PolicyCache::Actions;
    };
    fixture
        .admit_changed("off", |rule, claim, _| {
            cached(rule);
            claim.policy =
                PolicyDigest::of(&rule.build_policy(&web(), &CommitAuthority::Head).unwrap())
                    .unwrap();
        })
        .await
        .unwrap();
    refused(
        fixture
            .admit_changed("on", |rule, claim, _| {
                cached(rule);
                claim.policy =
                    PolicyDigest::of(rule.service(&web()).unwrap().policy.as_ref().unwrap())
                        .unwrap();
            })
            .await,
        "an audience",
    );
}

/// A grant's approval is charged per signature on the one budget its rule and GitHub's
/// token spend, before anything is verified: eight signatures beside the rule are refused
/// as overspent ahead of the token, which here no GitHub key signed. The same grant with
/// one signature is checked as usual.
#[tokio::test]
async fn a_grants_approval_is_charged_for_every_signature_before_anything_is_checked() {
    let fixture = fixture().await;
    let mut rule = fixture.rule();
    previewing(&mut rule);
    let preview = fixture.preview_of(&rule, "0000aaaa");
    let CommitAuthority::Approved(mut approval) =
        fixture.approved(&fixture.approval(&rule, &preview))
    else {
        unreachable!("an approved authority")
    };
    let signature = approval.signatures[0].clone();
    approval.signatures = vec![signature; 8];
    let grant = RuleGrant {
        commit: fork(),
        authority: CommitAuthority::Approved(approval),
        ..fixture.grant(&rule, "not a token".to_owned())
    };
    let result = fixture
        .admit(&grant, &holder(), Some(&fixture.record()), commit())
        .await;
    assert!(
        matches!(
            result,
            Err(Error::RuleGrantRefused(AuthorityRefusal::Overspent))
        ),
        "{result:?}"
    );
    let CommitAuthority::Approved(mut one) = grant.authority.clone() else {
        unreachable!("an approved authority")
    };
    one.signatures.truncate(1);
    let checked = fixture
        .admit(
            &RuleGrant {
                authority: CommitAuthority::Approved(one),
                ..grant
            },
            &holder(),
            Some(&fixture.record()),
            commit(),
        )
        .await;
    assert!(
        matches!(checked, Err(Error::RuleProofRefused(_))),
        "{checked:?}"
    );
}

/// A fork's commit builds once a person approves it for one preview, though Cloud's
/// dispatch ran on another commit, the branch head is a third, and the rule's pushers
/// leave out the dispatcher. Without the approval the same build is refused, and an
/// approval of anything else admits nothing.
#[tokio::test]
async fn an_approved_fork_commit_is_granted_on_a_run_of_another_commit() {
    let fixture = fixture().await;
    let preview = fixture.preview_of(&fixture.rule(), "0000aaaa");
    let build = |authority: CommitAuthority, pushers: Vec<u64>| {
        move |rule: &mut AutoDeployRule, claim: &mut BuildClaim, grant: &mut RuleGrant| {
            previewing(rule);
            rule.preview.as_mut().unwrap().pushers = pushers;
            claim.commit = fork();
            claim.authority = authority.clone();
            grant.commit = fork();
            grant.authority = authority;
        }
    };
    let approval = fixture.approval(&fixture.rule(), &preview);
    let admitted = fixture
        .admit_changed("fork", build(fixture.approved(&approval), vec![1]))
        .await
        .unwrap();
    assert_eq!(admitted.commit, fork());

    assert!(
        matches!(
            fixture
                .admit_changed("head-actor", build(CommitAuthority::Head, vec![1]))
                .await,
            Err(Error::RuleProofRefused(ProofRefusal::Claim(
                AuthorityRefusal::Mismatch {
                    field: MismatchField::ClaimActor
                }
            )))
        ),
        "the head path still bounds who pushed"
    );
    refused(
        fixture
            .admit_changed("head", build(CommitAuthority::Head, Vec::new()))
            .await,
        "a commit",
    );

    let parent = Namespace::parse("app").unwrap();
    let other_rule = fixture.preview_of(
        &AutoDeployRule {
            rule: RuleId::from_bytes([0x22; 16]),
            ..fixture.rule()
        },
        "0000aaaa",
    );
    let changed = [
        CommitApproval {
            rule: RuleId::from_bytes([0x22; 16]),
            ..approval.clone()
        },
        CommitApproval {
            generation: 2,
            ..approval.clone()
        },
        CommitApproval {
            repository_id: 1,
            ..approval.clone()
        },
        CommitApproval {
            commit: commit(),
            ..approval.clone()
        },
        CommitApproval {
            namespace: parent.clone(),
            ..approval.clone()
        },
        CommitApproval {
            namespace: other_rule,
            ..approval.clone()
        },
    ];
    for (jti, changed) in changed.iter().enumerate() {
        refused(
            fixture
                .admit_changed(
                    &format!("changed-{jti}"),
                    build(fixture.approved(changed), vec![1]),
                )
                .await,
            "a commit approval",
        );
    }
    // Under a rule for one branch, an approval stands for nothing, even one naming the
    // rule's own Environment. A Server keeps a rule's branch, so this one has never seen
    // the rule as a preview rule.
    let fixture = self::fixture().await;
    let authority = fixture.approved(&fixture.approval(&fixture.rule(), &parent));
    refused(
        fixture
            .admit_changed("branch", move |_, claim, grant| {
                claim.commit = fork();
                claim.authority = authority.clone();
                grant.commit = fork();
                grant.authority = authority;
            })
            .await,
        "a commit approval",
    );
}

/// The GitHub source of a GitHub rule, to change in place.
pub fn github_mut(rule: &mut AutoDeployRule) -> &mut GithubSource {
    match &mut rule.source {
        RuleSource::Github(source) => source,
        RuleSource::Registry(_) => panic!("a GitHub rule"),
    }
}

#[must_use]
pub fn api() -> ServiceName {
    ServiceName::parse("api").unwrap()
}

pub fn with_api(rule: &mut AutoDeployRule) {
    let api = RuleService {
        name: api(),
        ..rule.services[0].clone()
    };
    rule.services.insert(0, api);
}

#[cfg(test)]
impl Fixture {
    #[must_use]
    pub fn pick(
        &self,
        rule: &AutoDeployRule,
        commit: CommitSha,
    ) -> ployz_core::authority::SelectedCommit {
        ployz_core::authority::SelectedCommit {
            cluster: self.cluster,
            namespace: rule.namespace.clone(),
            rule: rule.rule,
            generation: rule.generation,
            rule_body_sha256: ployz_core::authority::RuleBodyDigest::of(
                &Signed::sign(rule, &self.signer).unwrap(),
            ),
            repository_id: rule.source.github().unwrap().repository_id,
            commit,
            builder_service: web(),
            run_services: vec![web()],
            issued_at: now(),
            signer: SignerKey::Device(self.signer.public().into()),
            proposal: None,
        }
    }

    #[must_use]
    pub fn picked(&self, pick: &ployz_core::authority::SelectedCommit) -> CommitAuthority {
        CommitAuthority::Selected(Signed::sign(pick, &self.signer).unwrap())
    }
}

#[cfg(test)]
fn picking<'a>(
    fixture: &'a Fixture,
    edit: impl FnOnce(&mut AutoDeployRule, &mut ployz_core::authority::SelectedCommit) + 'a,
) -> impl FnOnce(&mut AutoDeployRule, &mut BuildClaim, &mut RuleGrant) + 'a {
    move |rule, claim, grant| {
        with_api(rule);
        rule.services[1].policy.as_mut().unwrap().cache = PolicyCache::Actions;
        let mut pick = fixture.pick(rule, fork());
        edit(rule, &mut pick);
        let authority = fixture.picked(&pick);
        claim.commit = fork();
        claim.policy =
            PolicyDigest::of(&rule.build_policy(&grant.service, &authority).unwrap()).unwrap();
        claim.authority = authority.clone();
        grant.commit = fork();
        grant.authority = authority;
    }
}

#[tokio::test]
async fn a_picked_commit_is_granted_on_a_run_of_the_branch_head() {
    let fixture = fixture().await;
    let admitted = fixture
        .admit_changed("picked", picking(&fixture, |_, _| {}))
        .await
        .unwrap();
    assert_eq!(admitted.commit, fork());
}

#[tokio::test]
async fn a_pick_opens_only_its_own_producer_commit_and_rule_body() {
    let fixture = fixture().await;
    refused(
        fixture
            .admit_changed("api", |rule, claim, grant| {
                picking(&fixture, |_, _| {})(rule, claim, grant);
                claim.service = api();
                grant.service = api();
                claim.policy =
                    PolicyDigest::of(&rule.build_policy(&api(), &grant.authority).unwrap())
                        .unwrap();
            })
            .await,
        "a picked commit",
    );
    refused(
        fixture
            .admit_changed("other-commit", |rule, claim, grant| {
                picking(&fixture, |_, _| {})(rule, claim, grant);
                claim.commit = commit();
                grant.commit = commit();
            })
            .await,
        "a picked commit",
    );
    refused(
        fixture
            .admit_changed(
                "other-body",
                picking(&fixture, |rule, _| {
                    rule.services[1].template = PayloadDigest::parse(&"cd".repeat(32)).unwrap();
                }),
            )
            .await,
        "a picked commit",
    );
}

#[tokio::test]
async fn a_picked_build_that_turns_the_cache_on_is_refused() {
    let fixture = fixture().await;
    refused(
        fixture
            .admit_changed("cache", |rule, claim, grant| {
                picking(&fixture, |_, _| {})(rule, claim, grant);
                claim.policy =
                    PolicyDigest::of(rule.service(&web()).unwrap().policy.as_ref().unwrap())
                        .unwrap();
            })
            .await,
        "an audience",
    );
}

#[tokio::test]
async fn a_pick_under_an_older_generation_is_refused_once_a_newer_one_is_seen() {
    let fixture = fixture().await;
    fixture
        .admit_changed("next", |rule, claim, grant| {
            rule.generation += 1;
            claim.generation = rule.generation;
            let _ = grant;
        })
        .await
        .unwrap();
    let refused_old = fixture
        .admit_changed("old-pick", picking(&fixture, |_, _| {}))
        .await;
    assert!(
        matches!(refused_old, Err(Error::RuleGrantRefused(_))),
        "{refused_old:?}"
    );
}

#[tokio::test]
async fn a_pick_under_a_preview_rule_is_refused() {
    let fixture = fixture().await;
    refused(
        fixture
            .admit_changed("preview", |rule, claim, grant| {
                picking(&fixture, |_, _| {})(rule, claim, grant);
                previewing(rule);
                rule.preview.as_mut().unwrap().pushers = Vec::new();
                claim.policy =
                    PolicyDigest::of(&rule.build_policy(&web(), &grant.authority).unwrap())
                        .unwrap();
            })
            .await,
        "a picked commit",
    );
}

#[tokio::test]
async fn a_pick_issued_before_a_forget_is_refused() {
    let fixture = fixture().await;
    let forget = ployz_core::authority::version::Forget {
        service: ployz_core::QualifiedService::parse("app/web").unwrap(),
        signed_at: Timestamp::from_millis(now().as_millis() - 30_000).unwrap(),
    };
    fixture
        .machine
        .approvals
        .raise_floors(fixture.cluster, vec![forget], now())
        .await
        .unwrap();
    let admitted = fixture
        .admit_changed("forgotten", |rule, claim, grant| {
            rule.issued_at = now();
            picking(&fixture, |_, pick| {
                pick.issued_at = Timestamp::from_millis(now().as_millis() - 40_000).unwrap();
            })(rule, claim, grant);
        })
        .await;
    assert!(
        matches!(
            admitted,
            Err(Error::RuleGrantRefused(AuthorityRefusal::Forgotten { .. }))
        ),
        "{admitted:?}"
    );
}

#[tokio::test]
async fn a_pick_by_a_key_this_machine_doesnt_trust_is_refused() {
    let fixture = fixture().await;
    let stranger = Signer::from_seed(&[8; 32]);
    let admitted = fixture
        .admit_changed("stranger", |rule, claim, grant| {
            picking(&fixture, |_, _| {})(rule, claim, grant);
            let mut pick = fixture.pick(rule, fork());
            pick.signer = SignerKey::Device(stranger.public().into());
            let authority = CommitAuthority::Selected(Signed::sign(&pick, &stranger).unwrap());
            claim.authority = authority.clone();
            grant.authority = authority;
        })
        .await;
    assert!(
        matches!(
            admitted,
            Err(Error::RuleGrantRefused(AuthorityRefusal::UnknownKey { .. }))
        ),
        "{admitted:?}"
    );
}

/// GitHub as [`github`] answers it, while `key rm` of `removed` reaches the Machine as it
/// checks the token.
#[cfg(test)]
struct KeyRemovedDuringWait<'a> {
    github: FixedGithub,
    machine: &'a LocalMachine,
    removed: DeviceKey,
}

#[cfg(test)]
impl Github for KeyRemovedDuringWait<'_> {
    async fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> Result<GithubClaims, crate::github::oidc::TokenRefusal> {
        self.github.verify(token, now).await
    }

    async fn claims(
        &self,
        rule: &AutoDeployRule,
        token: &str,
        authority: &ployz_core::authority::CommitAuthority,
        now: Timestamp,
    ) -> Result<GithubClaims, ProofRefusal> {
        let key = self.removed;
        self.machine
            .owner
            .mutate(move |store| {
                store
                    .remove_key(
                        &crate::machine::KeyChangeHeld::for_test(),
                        ployz_core::authority::KeyRef::Signing { key },
                    )
                    .unwrap()
            })
            .await
            .unwrap();
        self.github.claims(rule, token, authority, now).await
    }

    async fn head(
        &self,
        repository_id: u64,
        branch: &str,
        reader: Option<&GithubToken>,
    ) -> Result<ployz_core::BranchHead, HeadError> {
        self.github.head(repository_id, branch, reader).await
    }
}

#[tokio::test]
async fn a_pick_whose_key_is_removed_while_github_answers_is_refused() {
    let fixture = fixture().await;
    let picker = Signer::from_seed(&[9; 32]);
    let device = DeviceKey::from(picker.public());
    fixture
        .machine
        .owner
        .mutate(move |store| store.approve_device(device).unwrap())
        .await
        .unwrap();
    let mut rule = fixture.rule();
    let mut claim = fixture.claim(&rule);
    let mut grant = fixture.grant(&rule, String::new());
    picking(&fixture, |_, _| {})(&mut rule, &mut claim, &mut grant);
    let mut pick = fixture.pick(&rule, fork());
    pick.signer = SignerKey::Device(picker.public().into());
    let authority = CommitAuthority::Selected(Signed::sign(&pick, &picker).unwrap());
    claim.authority = authority.clone();
    grant.authority = authority;
    grant.proof = GithubToken::new(fixture.token(&claim, "removed"));
    grant.rule = Signed::sign(&rule, &fixture.signer).unwrap();
    let github = KeyRemovedDuringWait {
        github: github(commit()),
        machine: &fixture.machine,
        removed: picker.public().into(),
    };
    let admitted = fixture
        .machine
        .admit_rule_grant(
            &grant,
            Some(&holder()),
            Some(&fixture.record()),
            &github,
            now(),
        )
        .await;
    assert!(
        matches!(
            admitted,
            Err(Error::RuleGrantRefused(AuthorityRefusal::UnknownKey { .. }))
        ),
        "{admitted:?}"
    );
}

#[tokio::test]
async fn a_pick_dated_ahead_of_the_clock_is_refused_under_a_current_rule() {
    let fixture = fixture().await;
    let admitted = fixture
        .admit_changed(
            "ahead",
            picking(&fixture, |_, pick| {
                pick.issued_at = Timestamp::from_millis(now().as_millis() + 3_600_000).unwrap();
            }),
        )
        .await;
    assert!(
        matches!(admitted, Err(Error::RuleGrantRefused(_))),
        "{admitted:?}"
    );
}
