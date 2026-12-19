//! A GitHub Actions runner's requests under a rule this Cluster holds, with no Cloud in
//! between: a check-in, a grant, and its build's Containers.
//!
//! Every request carries a GitHub token, checked before this Server asks GitHub anything
//! else. A check-in token names the Cluster and is spent here. A grant's is spent too. A
//! deploy's names the build and is never spent, so one token admits the build on every
//! Server of the rule.
//!
//!   check_in: token ─▶ audience ─▶ install? ─▶ held rules of the repository ─▶ claims
//!     ─▶ branch head ─▶ spend
//!   grant: held rule ─▶ admit_rule_grant
//!   deploy, run_hook: held rule ─▶ RuleProof online ─▶ admit_spec as an Operator ─▶ create

use ployz_core::{
    CheckedInRule, ContainerKind, ContainerWant, EnsuredContainer, MANAGEMENT_PORT,
    QualifiedService, RuleCheckIn, RuleCheckedIn, RuleId, RuleMachine, RuleRunnerDeploy,
    RuleRunnerGrant, RunTarget, Sealing,
    authority::{
        AuthorityRefusal, AutoDeployRule, Budget, CommitAuthority, MismatchField, RuleEvidence,
        RuleProof, Timestamp, rule::verify_signature,
    },
    check_in_audience,
};

use super::{
    Admit, AdmittedSpec, Error, LocalMachine,
    call::Call,
    consumption::floor_key,
    rule_grant::{AdmittedRule, Github},
};
use crate::{
    github::oidc::ProofRefusal,
    machine::{
        LocalMachineRecord,
        waypost::setting::{HeldRule, RuleRefusal, SettingConflict, Value},
    },
};

/// Why this Server refused a runner's request before any rule check ran.
#[derive(Debug, thiserror::Error)]
pub enum RuleRunnerRefusal {
    #[error("This GitHub token is not a check-in token for this Cluster.")]
    Audience,
    #[error("This Server holds no automatic deploy rule for this repository.")]
    NoRule,
    #[error("This Server holds no automatic deploy rule {0}.")]
    UnknownRule(RuleId),
    #[error("This Server won't hold the rule: {0}.")]
    Install(RuleRefusal),
    #[error("The rule to hold builds another repository than the token's run.")]
    InstallRepository,
    #[error(transparent)]
    Conflict(SettingConflict),
    #[error("A deploy creates a new Service Container, and run_hook a new pre-deploy hook.")]
    Kind,
    #[error("A runner's creation names no image ID. This Server checks the image itself.")]
    Pinned,
}

fn refused(refusal: RuleRunnerRefusal) -> Error {
    Error::RuleRunnerRefused(refusal)
}

impl LocalMachine {
    /// Check a runner in: verify its token names this Cluster, hold the rule it brings,
    /// find the held rules its run builds, read the branch head, and spend the token.
    ///
    /// # Errors
    /// [`Error::RuleProofRefused`] for a token GitHub did not sign or whose claims no held
    /// rule matches, [`Error::RuleRunnerRefused`] for another Cluster's token, a rule this
    /// Server won't hold or none held, [`Error::RuleGrantRefused`] for a stale commit or a
    /// spent token, and [`Error::RuleHeadUnread`] when GitHub doesn't answer for the head.
    pub async fn rule_check_in(
        &self,
        request: &RuleCheckIn,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<RuleCheckedIn, Error> {
        let record = self.record();
        let key = self.held_sealing_key(record.phase());
        let (cluster, key) = match (self.held_sealing(record.phase()), key) {
            (Some(Sealing::Held { public_key }), Some(key)) => (public_key, key),
            _ => return Err(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity)),
        };
        record.machine().ok_or(Error::NotParticipating)?;
        let claims = github
            .verify(request.token.as_str(), now)
            .await
            .map_err(|refusal| Error::RuleProofRefused(ProofRefusal::Token(refusal)))?;
        if claims.aud != check_in_audience(&cluster) {
            return Err(refused(RuleRunnerRefusal::Audience));
        }
        if let Some(install) = &request.install {
            let held = HeldRule::new(install.rule.clone(), install.templates.clone())
                .map_err(|refusal| refused(RuleRunnerRefusal::Install(refusal)))?;
            self.hold_rule(held, claims.repository_id).await?;
        }
        let record = self.record();
        let mut first_refusal = None;
        let mut matched = Vec::new();
        for held in record.held_rules() {
            let Some(rule) = trusted_body(&record, &held, cluster) else {
                continue;
            };
            if rule.ended
                || !rule.machines.contains(&record.id())
                || rule
                    .source
                    .github()
                    .is_none_or(|source| source.repository_id != claims.repository_id)
            {
                continue;
            }
            match rule.verify_claims(&claims, &CommitAuthority::Head) {
                Ok(()) => matched.push((held, rule)),
                Err(refusal) => {
                    first_refusal.get_or_insert(refusal);
                }
            }
        }
        let Some((_, first)) = matched.first() else {
            return Err(match first_refusal {
                Some(refusal) => Error::RuleProofRefused(ProofRefusal::Claim(refusal)),
                None => refused(RuleRunnerRefusal::NoRule),
            });
        };
        let source = first.github().map_err(Error::RuleGrantRefused)?;
        let head = github
            .head(
                source.repository_id,
                first.head_branch(&claims),
                request.reader.as_ref(),
            )
            .await
            .map_err(Error::RuleHeadUnread)?;
        if head != claims.sha {
            return Err(Error::RuleGrantRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::Commit,
            }));
        }
        let service =
            first
                .services
                .first()
                .ok_or(Error::RuleGrantRefused(AuthorityRefusal::Mismatch {
                    field: MismatchField::Service,
                }))?;
        self.approvals
            .consume_rule_proof(
                (first, None),
                &floor_key(
                    cluster,
                    &QualifiedService::new(first.namespace.clone(), service.name.clone()),
                ),
                Error::RuleGrantRefused,
                &claims.jti,
                claims.exp,
                now,
            )
            .await?;
        tracing::info!(
            repository = claims.repository_id,
            rules = matched.len(),
            "a rule runner checked in"
        );
        Ok(RuleCheckedIn {
            machine: record.id(),
            cluster,
            attest: key.attest().attest(),
            rules: matched
                .into_iter()
                .map(|(held, rule)| CheckedInRule {
                    machines: rule_machines(&record, &rule),
                    rule: held.signed,
                    templates: held.templates,
                })
                .collect(),
        })
    }

    /// Hold `held` for the Cluster, once it is signed by a key trusted now, builds
    /// `repository`, and fits. Holding the same generation again changes nothing.
    async fn hold_rule(&self, held: HeldRule, repository: u64) -> Result<(), Error> {
        let record = self.record();
        let cluster = record
            .membership_cluster
            .ok_or(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity))?;
        let body = held
            .fits(cluster)
            .map_err(|refusal| refused(RuleRunnerRefusal::Install(refusal)))?;
        if body
            .source
            .github()
            .is_none_or(|source| source.repository_id != repository)
        {
            return Err(refused(RuleRunnerRefusal::InstallRepository));
        }
        let mut budget = Budget::default();
        let trusted = record.trusted_keys();
        let charged = budget
            .charge(&held.signed, &trusted)
            .map_err(Error::RuleGrantRefused)?;
        verify_signature(charged, Some(cluster)).map_err(Error::RuleGrantRefused)?;
        if let Some(current) = record
            .held_rule(held.rule)
            .map_err(|conflict| refused(RuleRunnerRefusal::Conflict(conflict)))?
        {
            if current == held {
                return Ok(());
            }
            let current = current
                .body()
                .map_err(|refusal| refused(RuleRunnerRefusal::Install(refusal)))?;
            if current.generation >= body.generation {
                return Err(refused(RuleRunnerRefusal::Install(RuleRefusal::Older {
                    held: current.generation,
                    offered: body.generation,
                })));
            }
        }
        let rule = held.rule;
        self.owner
            .mutate(move |store| store.write_setting(Value::Rule(Box::new(held))))
            .await??;
        tracing::info!(%rule, generation = body.generation, "holding an automatic deploy rule");
        Ok(())
    }

    /// Admit a grant for a build of the held rule `request` names, as
    /// [`Self::admit_rule_grant`] does for one Cloud relays.
    ///
    /// # Errors
    /// [`Error::RuleRunnerRefused`] for a rule this Server doesn't hold, and every
    /// refusal of [`Self::admit_rule_grant`].
    pub async fn rule_runner_grant(
        &self,
        request: &RuleRunnerGrant,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<(AdmittedRule, ployz_core::RuleGrant), Error> {
        let held = self.held(request.rule)?;
        let grant = ployz_core::RuleGrant {
            rule: held.signed,
            proof: request.token.clone(),
            service: request.service.clone(),
            commit: request.commit,
            authority: request.authority.clone(),
            recipient: request.recipient,
            reader: request.reader.clone(),
        };
        let admitted = self
            .admit_rule_grant(
                &grant,
                Some(&request.holder),
                request.sealed.as_ref(),
                github,
                now,
            )
            .await?;
        Ok((admitted, grant))
    }

    /// The proof a runner's creation carries: the held rule, its token as online evidence,
    /// and the build it claims. A deploy makes a Service Container and run_hook a hook.
    ///
    /// # Errors
    /// [`Error::RuleRunnerRefused`] for a rule this Server doesn't hold, a creation of
    /// another kind, or one that names its image ID.
    pub fn rule_runner_proof(
        &self,
        request: &RuleRunnerDeploy,
        kind: ContainerKind,
    ) -> Result<RuleProof, Error> {
        let ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &request.want
        else {
            return Err(refused(RuleRunnerRefusal::Kind));
        };
        if new.slot.kind != kind {
            return Err(refused(RuleRunnerRefusal::Kind));
        }
        if new.image_id.is_some() {
            return Err(refused(RuleRunnerRefusal::Pinned));
        }
        Ok(RuleProof {
            rule: self.held(request.rule)?.signed,
            evidence: RuleEvidence::Online(request.token.clone()),
            claim: Some(request.claim.clone()),
            reader: request.reader.clone(),
        })
    }

    /// Create a runner's Container under the held rule, as an Operator whose only proof is
    /// the rule's. Answers with the verified build a later Server takes in place of a token.
    ///
    /// # Errors
    /// As [`Self::rule_runner_proof`], [`Self::admit_spec`] and the creation.
    pub async fn rule_runner_deploy(
        &self,
        request: RuleRunnerDeploy,
        kind: ContainerKind,
    ) -> Result<EnsuredContainer, Error> {
        let proof = self.rule_runner_proof(&request, kind)?;
        let local = self.clone().at(Call::daemon_for_operator());
        local.refuse_departing()?;
        let admitted = local
            .admit_spec(&request.want, Some(&proof), &[], Admit::Record)
            .await?;
        let issued = admitted.as_ref().and_then(AdmittedSpec::verified);
        let ensured = Box::pin(local.ensure_container(request.want, admitted)).await?;
        Ok(match ensured {
            EnsuredContainer::Ensured {
                now,
                health,
                rotation_written,
                ..
            } => EnsuredContainer::Ensured {
                now,
                health,
                verified: issued,
                rotation_written,
            },
            refused @ EnsuredContainer::Refused { .. } => refused,
        })
    }

    fn held(&self, rule: RuleId) -> Result<HeldRule, Error> {
        self.record()
            .held_rule(rule)
            .map_err(|conflict| refused(RuleRunnerRefusal::Conflict(conflict)))?
            .ok_or_else(|| refused(RuleRunnerRefusal::UnknownRule(rule)))
    }
}

/// The body of `held` when a key trusted now signed it for `cluster`.
fn trusted_body(
    record: &LocalMachineRecord,
    held: &HeldRule,
    cluster: ployz_core::SealingPublicKey,
) -> Option<AutoDeployRule> {
    let trusted = record.trusted_keys();
    let mut budget = Budget::default();
    let charged = budget.charge(&held.signed, &trusted).ok()?;
    verify_signature(charged, Some(cluster))
        .ok()
        .map(|(rule, _)| rule)
}

/// Where a runner dials each Server of `rule`: its Management Identity, at
/// [`MANAGEMENT_PORT`] on its public IP and each endpoint it advertises.
fn rule_machines(record: &LocalMachineRecord, rule: &AutoDeployRule) -> Vec<RuleMachine> {
    record
        .assignments()
        .iter()
        .filter(|machine| rule.machines.contains(&machine.id))
        .map(|machine| {
            let mut ips: Vec<_> = machine
                .public_ip
                .into_iter()
                .chain(machine.advertised_endpoints.iter().map(|end| end.0.ip()))
                .collect();
            ips.dedup();
            RuleMachine {
                id: machine.id,
                management_identity: machine.runtime.management_identity,
                addresses: ips
                    .into_iter()
                    .map(|ip| std::net::SocketAddr::new(ip, MANAGEMENT_PORT))
                    .collect(),
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "rule_runner_tests.rs"]
mod tests;
