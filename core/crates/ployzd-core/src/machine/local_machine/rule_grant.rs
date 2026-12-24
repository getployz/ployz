//! A Build Grant under an automatic deploy rule: every check a grant Machine runs on its
//! own facts before it opens the build's Sealed record.
//!
//! The rule's signature, this Machine's place in it, the GitHub token and its claims, the
//! audience recomputed from what this Machine holds, the commit's authority read from
//! GitHub now, and the Sealed record's digest all pass first. Then the token is spent.
//! Nothing here opens a Sealed value, and nothing trusts Cloud's word for a fact.

use ployz_core::authority::MismatchField;
use std::future::Future;

use ployz_core::{
    BranchHead, BuildGrantId, GithubToken, RuleGrant, SealedRecord,
    authority::{
        AuthorityRefusal, AutoDeployRule, Budget, BuildClaim, BuildStage, ChargedAuthority,
        CommitAuthority, CommitSha, GithubClaims, PolicyDigest, RecipientKey, RuleBodyDigest,
        SealedDigest, SelectedFacts, SelectedRole, Timestamp, rule::verify_signature,
    },
};

use super::{Admit, Error, LocalMachine};
use crate::github::{
    head::{GithubApi, HeadError},
    oidc::{IssuerKeys, ProofRefusal, TokenRefusal},
};

/// What a rule grant learns from GitHub: a token's verified claims, a branch head, and
/// how a branch stands to a commit.
pub trait Github: Sync {
    /// The claims of `token` once its signature, issuer and lifetime at `now` check out,
    /// before any rule is known.
    fn verify(
        &self,
        token: &str,
        now: Timestamp,
    ) -> impl Future<Output = Result<GithubClaims, TokenRefusal>> + Send;

    /// The claims of `token` once its signature, issuer and every claim `rule` names for
    /// a build under `authority` check out, and its lifetime at `now`.
    fn claims(
        &self,
        rule: &AutoDeployRule,
        token: &str,
        authority: &CommitAuthority,
        now: Timestamp,
    ) -> impl Future<Output = Result<GithubClaims, ProofRefusal>> + Send;

    /// The commit `branch` of repository `repository_id` points at now, on GitHub's clock.
    fn head(
        &self,
        repository_id: u64,
        branch: &str,
        reader: Option<&GithubToken>,
    ) -> impl Future<Output = Result<BranchHead, HeadError>> + Send;
}

/// GitHub itself: its issuer's keys over TLS, and `api.github.com`.
pub struct GithubOnline {
    keys: IssuerKeys,
    api: GithubApi,
}

impl GithubOnline {
    pub(crate) const fn api(&self) -> &GithubApi {
        &self.api
    }

    pub fn shared() -> Option<&'static Self> {
        static SHARED: std::sync::OnceLock<Option<GithubOnline>> = std::sync::OnceLock::new();
        SHARED
            .get_or_init(|| match Self::clients() {
                (Ok(keys), Ok(api)) => Some(Self { keys, api }),
                (Err(error), _) => {
                    tracing::warn!(%error, "could not build the GitHub token key client");
                    None
                }
                (_, Err(error)) => {
                    tracing::warn!(%error, "could not build the GitHub API client");
                    None
                }
            })
            .as_ref()
    }

    fn clients() -> (
        Result<IssuerKeys, crate::github::oidc::KeysError>,
        Result<GithubApi, crate::github::head::HeadError>,
    ) {
        #[cfg(feature = "verify-faults")]
        if let Some(origin) = lab_github() {
            tracing::warn!(%origin, "rule grants check GitHub as a verify lab's fake");
            return (IssuerKeys::lab(&origin), GithubApi::lab(origin));
        }
        (IssuerKeys::github(), GithubApi::github())
    }
}

#[cfg(feature = "verify-faults")]
fn lab_github() -> Option<url::Url> {
    let origin = std::fs::read_to_string("/etc/default/ployz-verify-github").ok()?;
    url::Url::parse(origin.trim()).ok()
}

impl Github for GithubOnline {
    async fn verify(&self, token: &str, now: Timestamp) -> Result<GithubClaims, TokenRefusal> {
        self.keys.verify(token, now).await
    }

    async fn claims(
        &self,
        rule: &AutoDeployRule,
        token: &str,
        authority: &CommitAuthority,
        now: Timestamp,
    ) -> Result<GithubClaims, ProofRefusal> {
        self.keys.check(rule, token, authority, now).await
    }

    async fn head(
        &self,
        repository_id: u64,
        branch: &str,
        reader: Option<&GithubToken>,
    ) -> Result<BranchHead, HeadError> {
        self.api
            .branch_head(repository_id, branch, reader_token(reader).as_ref())
            .await
    }
}

fn reader_token(reader: Option<&GithubToken>) -> Option<crate::github::head::GithubToken> {
    reader.map(|token| crate::github::head::GithubToken::new(token.as_str().into()))
}

/// GitHub as a test fixes it: tokens verify against `keys` at `now` and every branch points
/// at `head`. Like GitHub, it names no branch without a name.
#[cfg(any(test, feature = "test-support"))]
pub struct FixedGithub {
    pub(crate) keys: crate::github::oidc::KeySet,
    pub(crate) head: CommitSha,
    pub(crate) now: Timestamp,
}

#[cfg(any(test, feature = "test-support"))]
impl FixedGithub {
    /// The clock a test's tokens are valid at, in place of `_now`.
    #[must_use]
    pub const fn now(&self, _now: Timestamp) -> Timestamp {
        self.now
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Github for FixedGithub {
    async fn verify(&self, token: &str, now: Timestamp) -> Result<GithubClaims, TokenRefusal> {
        crate::github::oidc::verify(token, &self.keys, now)
    }

    async fn claims(
        &self,
        rule: &AutoDeployRule,
        token: &str,
        authority: &CommitAuthority,
        now: Timestamp,
    ) -> Result<GithubClaims, ProofRefusal> {
        let claims =
            crate::github::oidc::verify(token, &self.keys, now).map_err(ProofRefusal::Token)?;
        rule.verify_claims(&claims, authority)
            .map_err(ProofRefusal::Claim)?;
        Ok(claims)
    }

    async fn head(
        &self,
        _repository_id: u64,
        branch: &str,
        _reader: Option<&GithubToken>,
    ) -> Result<BranchHead, HeadError> {
        if branch.is_empty() {
            return Err(HeadError::Branch {
                branch: branch.to_owned(),
            });
        }
        Ok(ployz_decide::branch_head::read(self.head, Timestamp::now()))
    }
}

/// A rule grant every check passed, its token spent: what the minted grant remembers and
/// seals its build secrets under.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedRule {
    pub(crate) recipient: RecipientKey,
    /// The grant token's audience, which binds the sealed response to this one build.
    pub(crate) audience: String,
    pub(crate) rule: ployz_core::authority::RuleId,
    pub(crate) generation: u64,
    pub(crate) service: ployz_core::ServiceName,
    pub(crate) commit: CommitSha,
}

impl LocalMachine {
    /// Admit a grant for `holder` under `grant`'s rule, with `sealed` the record Cloud
    /// relays, at `now`. Every check runs before anything opens, in the order the body
    /// runs them, and the token is spent last. Only the branch head, or a commit a person
    /// approved for a preview, builds.
    ///
    /// # Errors
    /// Returns [`Error::RuleGrantRefused`] naming what does not match,
    /// [`Error::RuleProofRefused`] for a token GitHub did not sign or that names another
    /// repository, ref, event, workflow, builder or runner, [`Error::RuleHeadUnread`]
    /// when GitHub does not answer for the branch head, and [`Error::ApprovalRecord`] when
    /// the spent token cannot be recorded.
    pub async fn admit_rule_grant(
        &self,
        grant: &RuleGrant,
        holder: Option<&BuildGrantId>,
        sealed: Option<&SealedRecord>,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<AdmittedRule, Error> {
        let record = self.record();
        let cluster = self
            .held_sealing(record.phase())
            .and_then(ployz_core::Sealing::held_key)
            .ok_or(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity))?;
        let clock = self.clock_at(move || now).await?;
        let trusted = clock.trusted;
        // One budget across the rule, the approval and GitHub's token, each charged before
        // any is checked, as a creation spends.
        let mut budget = Budget::default();
        let charged = budget
            .charge(&grant.rule, &trusted)
            .map_err(Error::RuleGrantRefused)?;
        let authority = grant
            .authority
            .charge(&mut budget, &trusted)
            .map_err(Error::RuleGrantRefused)?;
        budget.reserve_one().map_err(Error::RuleGrantRefused)?;
        let (rule, _) =
            verify_signature(charged, Some(cluster)).map_err(Error::RuleGrantRefused)?;
        let refused = |field: MismatchField| {
            tracing::warn!(rule = %rule.rule, field = field.text(), "refused a rule build's grant");
            Error::RuleGrantRefused(AuthorityRefusal::Mismatch { field })
        };
        record.machine().ok_or(Error::NotParticipating)?;
        if !rule.machines.contains(&record.id()) {
            return Err(refused(MismatchField::Machine));
        }
        // An ended generation still supersedes every one below it.
        self.mark_rule(&rule, Admit::Record, Error::RuleGrantRefused)
            .await?;
        if rule.ended {
            return Err(refused(MismatchField::EndedRule));
        }
        let service = rule
            .service(&grant.service)
            .ok_or_else(|| refused(MismatchField::Service))?;
        let qualified =
            ployz_core::QualifiedService::new(rule.namespace.clone(), grant.service.clone());
        self.rule_floor(cluster, &qualified, &rule, now)
            .await?
            .map_err(Error::RuleGrantRefused)?;
        let holder = holder.ok_or_else(|| refused(MismatchField::Holder))?;
        // A registry rule builds nothing, so it grants no push.
        let source = rule
            .source
            .github()
            .ok_or_else(|| refused(MismatchField::RuleSource))?;
        let policy = rule
            .build_policy(&grant.service, &grant.authority)
            .ok_or_else(|| refused(MismatchField::Policy))?;
        let claims = github
            .claims(&rule, grant.proof.as_str(), &grant.authority, now)
            .await
            .map_err(Error::RuleProofRefused)?;
        let expected = BuildClaim {
            cluster,
            rule: rule.rule,
            generation: rule.generation,
            service: grant.service.clone(),
            policy: PolicyDigest::of(&policy).map_err(|_| refused(MismatchField::Policy))?,
            commit: grant.commit,
            authority: grant.authority.clone(),
            stage: BuildStage::Grant {
                holder: *holder,
                recipient: grant.recipient,
            },
        };
        let audience = expected
            .audience()
            .map_err(|_| refused(MismatchField::Audience))?;
        if claims.aud != audience {
            return Err(refused(MismatchField::Audience));
        }
        let mut picked = None;
        match authority {
            // The builder checked out the approved commit; Cloud's dispatch ran on another.
            approved @ ChargedAuthority::Approved(_) => rule
                .verify_authority(approved, cluster, grant.commit, None)
                .map_err(Error::RuleGrantRefused)?,
            // A pick names its commit and producer under this exact body: the builder checked
            // out that commit, and the run's own `sha` is the branch head it was dispatched on.
            ChargedAuthority::Selected(selected) => {
                if rule.preview.is_some() {
                    return Err(refused(MismatchField::SelectedCommit));
                }
                let (selected, by) = rule
                    .verify_selected(
                        &selected,
                        &SelectedFacts {
                            cluster,
                            rule_body: RuleBodyDigest::of(&grant.rule),
                            commit: grant.commit,
                            producer: &grant.service,
                            role: SelectedRole::Producer,
                        },
                    )
                    .map_err(|refusal| {
                        tracing::warn!(rule = %rule.rule, %refusal, "refused a picked commit's grant");
                        Error::RuleGrantRefused(refusal)
                    })?;
                picked = Some((by, selected.issued_at));
            }
            ChargedAuthority::Head => {
                if grant.commit != claims.sha {
                    return Err(refused(MismatchField::Commit));
                }
                let head = github
                    .head(
                        source.repository_id,
                        rule.head_branch(&claims),
                        grant.reader.as_ref(),
                    )
                    .await
                    .map_err(Error::RuleHeadUnread)?;
                if head.commit != grant.commit {
                    return Err(refused(MismatchField::Commit));
                }
            }
        }
        let digest = sealed
            .map(SealedDigest::of)
            .transpose()
            .map_err(|_| refused(MismatchField::SealedValues))?;
        if digest != service.secrets {
            return Err(refused(MismatchField::SealedValues));
        }
        // The keys as they stand now, after GitHub answered: a removal acknowledged
        // during that wait retires the pick.
        if let Some((by, _)) = &picked {
            self.clock_at(move || now)
                .await?
                .trusted
                .covers(by, ployz_core::authority::Ask::Selected)
                .map_err(Error::RuleGrantRefused)?;
        }
        self.approvals
            .consume_rule_proof(
                (&rule, picked.map(|(_, at)| at)),
                &super::consumption::floor_key(cluster, &qualified),
                Error::RuleGrantRefused,
                &claims.jti,
                claims.exp,
                now,
            )
            .await?;
        tracing::info!(
            rule = %rule.rule,
            generation = rule.generation,
            service = %grant.service,
            commit = %grant.commit,
            "admitted a rule build's grant"
        );
        Ok(AdmittedRule {
            recipient: grant.recipient,
            audience,
            rule: rule.rule,
            generation: rule.generation,
            service: grant.service.clone(),
            commit: grant.commit,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "rule_grant_tests.rs"]
pub mod tests;
