//! A GitHub Actions runner's requests under a rule this Cluster holds, with no Cloud in
//! between: a check-in, a grant, and its build's Containers.
//!
//! Every request carries a GitHub token, checked before this Server asks GitHub anything
//! else. A check-in token names the Cluster and is spent here. A grant's is spent too. A
//! deploy's names the build and is never spent, so one token admits the build on every
//! Server of the rule.

use ployz_core::{
    AcquireDeployLeaseRequest, AnonymousVolumes, CheckedInRule, ContainerKind, ContainerLocator,
    ContainerObservation, ContainerWant, CopyRotation, DeployLease, DeployLeaseAcquired,
    DeployLeaseReleased, DeployLeaseRenewed, Drain, EnsuredContainer, HeldRules, HoldRuleRequest,
    ListRulesRequest, MANAGEMENT_PORT, QualifiedService, ReleaseDeployLeaseRequest,
    RenewDeployLeaseRequest, RuleBuilt, RuleCheckIn, RuleCheckedIn, RuleCopy, RuleHeld, RuleId,
    RuleInstall, RuleLeaseStep, RuleMachine, RuleRunnerCopies, RuleRunnerDeploy, RuleRunnerGrant,
    RuleRunnerLease, RuleRunnerReply, RuleRunnerRetire, RunTarget, Sealing,
    authority::{
        AuthorityRefusal, AutoDeployRule, Budget, BuildClaim, BuildStage, CommitAuthority,
        MismatchField, PolicyDigest, RuleEvidence, RuleProof, Timestamp, rule::verify_signature,
    },
    check_in_audience,
};

use super::{
    Admit, AdmittedBy, AdmittedSpec, Error, LocalMachine,
    call::Call,
    consumption::floor_key,
    deploy_lease::{DeployFence, Touches, under},
    rule_grant::{AdmittedRule, Github},
};
use crate::{
    github::oidc::ProofRefusal,
    machine::{
        LocalMachineRecord,
        waypost::setting::{HeldRule, RuleRefusal, SettingConflict, Value},
    },
};

/// Why this Server refused a runner's request when no rule's own check did.
#[derive(Debug, thiserror::Error)]
pub enum RuleRunnerRefusal {
    #[error("This GitHub token is not a check-in token for this Cluster.")]
    Audience,
    #[error("This Server holds no automatic deploy rule for this repository.")]
    NoRule,
    #[error("This check-in token was already used here. Ask GitHub for a new one.")]
    Replayed,
    #[error("This Server holds no automatic deploy rule {0}.")]
    UnknownRule(RuleId),
    #[error("This Server won't hold the rule: {0}.")]
    Install(RuleRefusal),
    #[error("The rule to hold builds another repository than the token's run.")]
    InstallRepository,
    #[error("The rule to hold has ended, so it deploys nothing.")]
    InstallEnded,
    #[error("The rule to hold doesn't deploy to this Server.")]
    InstallElsewhere,
    #[error(transparent)]
    Conflict(SettingConflict),
    #[error("A deploy creates a new Service Container, and run_hook a new pre-deploy hook.")]
    Kind,
    #[error("A runner's creation names no image ID. This Server checks the image itself.")]
    Pinned,
    #[error("This Container is not a copy or ended hook of the rule's Services.")]
    NotTheRules,
    #[error("This copy is routed, and no running, routed copy on this Server replaced it yet.")]
    NotReplaced,
}

fn refused(refusal: RuleRunnerRefusal) -> Error {
    Error::RuleRunnerRefused(refusal)
}

impl LocalMachine {
    /// Every rule this Server holds that a key it trusts now signed, with each Service's
    /// spec.
    #[expect(clippy::unused_async, reason = "served by the pass-through handlers")]
    pub async fn list_rules(&self, _: ListRulesRequest) -> Result<HeldRules, Error> {
        let rules = self
            .record()
            .held_rules()
            .into_iter()
            .map(|held| RuleInstall {
                rule: held.signed,
                templates: held.templates,
            })
            .collect();
        Ok(HeldRules { rules })
    }

    /// Hold a rule a person signed, as a runner's check-in holds one it brings: only when
    /// a key trusted now signed it, it names this Server, and it is the same generation as,
    /// or newer than, every one Servers hold for it.
    ///
    /// # Errors
    /// [`Error::RuleRunnerRefused`] for a rule this Server won't hold, and
    /// [`Error::RuleGrantRefused`] for one no trusted key signed.
    pub async fn hold_rule(&self, request: HoldRuleRequest) -> Result<RuleHeld, Error> {
        let record = self.record();
        let RuleInstall { rule, templates } = request.install;
        let held = HeldRule::new(rule, templates)
            .map_err(|refusal| refused(RuleRunnerRefusal::Install(refusal)))?;
        let body = check_hold(&record, &held)?;
        let (rule, generation) = (held.rule, body.generation);
        self.owner
            .mutate(move |store| store.write_setting(Value::Rule(Box::new(held))))
            .await??;
        tracing::info!(%rule, generation, "holding an automatic deploy rule");
        Ok(RuleHeld { generation })
    }

    /// Check a runner in: verify its token names this Cluster, hold the rule it brings,
    /// find the held rules its run builds, read the branch head, and spend the token.
    ///
    /// # Errors
    /// [`Error::RuleProofRefused`] for a token GitHub did not sign or whose claims no held
    /// rule matches, [`Error::RuleRunnerRefused`] for another Cluster's token, a rule this
    /// Server won't hold or none held, [`Error::RuleGrantRefused`] for a brought rule no
    /// trusted key signed, a stale commit or a spent token, and [`Error::RuleHeadUnread`]
    /// when GitHub doesn't answer for the head.
    pub async fn rule_check_in(
        &self,
        request: &RuleCheckIn,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<RuleCheckedIn, Error> {
        let record = self.record();
        let cluster = record
            .membership_cluster
            .ok_or(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity))?;
        record.machine().ok_or(Error::NotParticipating)?;
        // With nothing held or brought no token can matter, so GitHub isn't asked; a brought
        // rule is checked here first for the same reason.
        if request.install.is_none() && record.held_rules().is_empty() {
            return Err(refused(RuleRunnerRefusal::NoRule));
        }
        let install = match &request.install {
            Some(install) => {
                let held = HeldRule::new(install.rule.clone(), install.templates.clone())
                    .map_err(|refusal| refused(RuleRunnerRefusal::Install(refusal)))?;
                Some((check_hold(&record, &held)?, held))
            }
            None => None,
        };
        let claims = github
            .verify(request.token.as_str(), now)
            .await
            .map_err(|refusal| Error::RuleProofRefused(ProofRefusal::Token(refusal)))?;
        if claims.aud != check_in_audience(&cluster) {
            return Err(refused(RuleRunnerRefusal::Audience));
        }
        let install = match install {
            Some((body, held)) => {
                if body
                    .source
                    .github()
                    .is_none_or(|source| source.repository_id != claims.repository_id)
                {
                    return Err(refused(RuleRunnerRefusal::InstallRepository));
                }
                Some(held)
            }
            None => None,
        };
        let candidates = record
            .held_rules()
            .into_iter()
            .filter(|held| {
                install
                    .as_ref()
                    .is_none_or(|brought| brought.rule != held.rule)
            })
            .chain(install.clone());
        let mut first_refusal = None;
        let mut matched = Vec::new();
        for held in candidates {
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
                |refusal| {
                    if refusal == AuthorityRefusal::ProofReplayed {
                        refused(RuleRunnerRefusal::Replayed)
                    } else {
                        Error::RuleGrantRefused(refusal)
                    }
                },
                &claims.jti,
                claims.exp,
                now,
            )
            .await?;
        // Held only once its run proved it builds the rule's branch at its head.
        if let Some((held, body)) = matched.iter().find(|(held, _)| {
            install
                .as_ref()
                .is_some_and(|brought| brought.rule == held.rule)
        }) {
            let (held, rule, generation) = (held.clone(), held.rule, body.generation);
            self.owner
                .mutate(move |store| store.write_setting(Value::Rule(Box::new(held))))
                .await??;
            tracing::info!(%rule, generation, "holding an automatic deploy rule");
        }
        tracing::info!(
            repository = claims.repository_id,
            rules = matched.len(),
            "a rule runner checked in"
        );
        let attest = match (
            self.held_sealing(record.phase()),
            self.held_sealing_key(record.phase()),
        ) {
            (Some(Sealing::Held { public_key }), Some(key)) if public_key == cluster => {
                key.attest().attest()
            }
            _ => return Err(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity)),
        };
        // Only the live view carries another Server's Management Identity.
        let live = self
            .machines
            .as_ref()
            .and_then(crate::owners::MachineView::current);
        Ok(RuleCheckedIn {
            machine: record.id(),
            cluster,
            attest,
            rules: matched
                .into_iter()
                .map(|(held, rule)| CheckedInRule {
                    machines: rule_machines(&record, live.as_deref(), &rule),
                    rule: held.signed,
                    templates: held.templates,
                })
                .collect(),
        })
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
        let (rule, claims) = self
            .runner_token(&held, &request.token, &request.authority, github, now)
            .await?;
        let mismatch = |field| Error::RuleGrantRefused(AuthorityRefusal::Mismatch { field });
        let policy = rule
            .build_policy(&request.service, &request.authority)
            .ok_or_else(|| mismatch(MismatchField::Policy))?;
        let audience = BuildClaim {
            cluster: rule.cluster,
            rule: rule.rule,
            generation: rule.generation,
            service: request.service.clone(),
            policy: PolicyDigest::of(&policy).map_err(|_| mismatch(MismatchField::Policy))?,
            commit: request.commit,
            authority: request.authority.clone(),
            stage: BuildStage::Grant {
                holder: request.holder,
                recipient: request.recipient,
            },
        }
        .audience()
        .map_err(|_| mismatch(MismatchField::Audience))?;
        if claims.aud != audience {
            return Err(mismatch(MismatchField::Audience));
        }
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

    /// Check a runner's built claim: the held rule, a token GitHub signed for it whose
    /// audience is the claim, and a claim of a built image of the rule's live generation.
    /// Only that passes before a step touches a lease, a record or a Container.
    ///
    /// # Errors
    /// [`Error::RuleRunnerRefused`] for a rule this Server doesn't hold,
    /// [`Error::RuleProofRefused`] for a token GitHub did not sign for the rule, and
    /// [`Error::RuleDeployRefused`] for a claim of another rule, generation or stage.
    async fn built(
        &self,
        built: &RuleBuilt,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<(HeldRule, AutoDeployRule), Error> {
        let held = self.held(built.rule)?;
        let (rule, claims) = self
            .runner_token(&held, &built.token, &built.claim.authority, github, now)
            .await?;
        // Only a built image of this rule's live generation passes, so a grant's token and
        // claim never reach the records a deploy's checks write.
        let claim = &built.claim;
        let record = self.record();
        let attest = self.held_attest(record.phase());
        let field = if claim.cluster != rule.cluster || claim.rule != rule.rule {
            Some(MismatchField::Rule)
        } else if rule.ended {
            Some(MismatchField::EndedRule)
        } else if !rule.machines.contains(&record.id()) {
            Some(MismatchField::Machine)
        } else if claim.generation != rule.generation {
            Some(MismatchField::Generation)
        } else if !matches!(claim.stage, BuildStage::Built { .. }) {
            Some(MismatchField::Stage)
        } else if !matches!(claim.stage, BuildStage::Built { attest: built, .. } if Some(built) == attest)
        {
            Some(MismatchField::AttestKey)
        } else if claim.audience().ok().as_deref() != Some(claims.aud.as_str()) {
            Some(MismatchField::Audience)
        } else {
            None
        };
        if let Some(field) = field {
            return Err(Error::RuleDeployRefused(
                super::rule_deploy::RuleDeployRefusal::Rule(AuthorityRefusal::Mismatch { field }),
            ));
        }
        Ok((held, rule))
    }

    /// Take, renew or end this Server's Deploy lease for the rule's Environment.
    ///
    /// # Errors
    /// As [`Self::built`].
    pub async fn rule_runner_lease(
        &self,
        request: RuleRunnerLease,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<RuleRunnerReply, Error> {
        let (_, rule) = self.built(&request.built, github, now).await?;
        Ok(match request.step {
            RuleLeaseStep::Acquire {
                holder_run,
                resend_key,
                ttl_seconds,
            } => RuleRunnerReply::LeaseAcquired(
                // The holder's name is a person's or another run's, not this runner's to read.
                match self
                    .acquire_deploy_lease(AcquireDeployLeaseRequest {
                        environment: rule.namespace,
                        holder_run,
                        resend_key,
                        ttl_seconds,
                    })
                    .await?
                {
                    DeployLeaseAcquired::Held {
                        expires_in_seconds, ..
                    } => DeployLeaseAcquired::Held {
                        holder_run: None,
                        expires_in_seconds,
                    },
                    granted @ DeployLeaseAcquired::Granted { .. } => granted,
                },
            ),
            // A lease of another Environment is not this rule's to keep or end.
            RuleLeaseStep::Renew { lease_id } => RuleRunnerReply::LeaseRenewed(
                if self.deploy_leases.granted(&rule.namespace, lease_id) {
                    self.renew_deploy_lease(RenewDeployLeaseRequest { lease_id })
                        .await?
                } else {
                    DeployLeaseRenewed::Lost
                },
            ),
            RuleLeaseStep::Release { lease_id } => RuleRunnerReply::LeaseReleased(
                if self.deploy_leases.granted(&rule.namespace, lease_id) {
                    self.release_deploy_lease(ReleaseDeployLeaseRequest { lease_id })
                        .await?
                } else {
                    DeployLeaseReleased::Lost
                },
            ),
        })
    }

    /// The rule's copies on this Server, read under the runner's lease.
    ///
    /// # Errors
    /// As [`Self::built`], and [`Error::DeployLeaseLost`] unless the lease is this Server's
    /// live grant for the rule's Environment.
    pub async fn rule_runner_copies(
        &self,
        request: &RuleRunnerCopies,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<Vec<RuleCopy>, Error> {
        let (_, rule) = self.built(&request.built, github, now).await?;
        let _fence = self
            .rule_fence(&rule, &request.deploy_lease, Touches::Listing)
            .await?;
        let machine = self.record().id();
        let observed = self.docker()?.lifecycle().list_managed(&machine).await?;
        Ok(observed
            .iter()
            .filter(|copy| of_rule(&rule, copy))
            .map(|copy| RuleCopy {
                id: copy.container_id,
                service: copy.service_name().clone(),
                service_id: copy.service_id(),
                kind: copy.kind,
                image: copy.resolved_spec.container.image.clone(),
                r#gen: copy.copy_gen(),
                rotation: copy.rotation.clone(),
                runtime: copy.runtime.clone(),
                replaced_by: copy.replaced_by,
            })
            .collect())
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
            rule: self.held(request.built.rule)?.signed,
            evidence: RuleEvidence::Online(request.built.token.clone()),
            claim: Some(request.built.claim.clone()),
            reader: request.built.reader.clone(),
        })
    }

    /// Create a runner's Container under the held rule and the runner's lease, as an
    /// Operator whose only proof is the rule's. A deploy makes a Service Container and
    /// run_hook a hook. Answers with the verified build a later Server takes in place of a
    /// token.
    ///
    /// # Errors
    /// As [`Self::rule_runner_proof`], [`Self::built`], [`Self::rule_fence`],
    /// [`Self::admit_spec`] and the creation.
    pub async fn rule_runner_deploy(
        &self,
        request: RuleRunnerDeploy,
        kind: ContainerKind,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<EnsuredContainer, Error> {
        let proof = self.rule_runner_proof(&request, kind)?;
        let (_, rule) = self.built(&request.built, github, now).await?;
        let fence = self
            .rule_fence(&rule, &request.deploy_lease, Touches::Want(&request.want))
            .await?;
        let local = self.clone().at(Call::daemon_for_operator());
        local.refuse_departing()?;
        under(fence, async move {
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
        })
        .await
        .map_err(Error::OperationTask)?
    }

    /// Take a copy of the rule's Service out of routing and remove it, once a copy this
    /// Server made to replace it runs and is routed, so a runner can't lower what serves.
    /// A copy out of routing that this rule made, and a pre-deploy hook of the rule that
    /// has exited, are removed as they are. Anonymous Volumes go only with a replaced copy.
    ///
    /// # Errors
    /// As [`Self::built`] and [`Self::rule_fence`], [`Error::RuleRunnerRefused`] for a
    /// copy outside the rule or one no routed copy replaced, and as the removal.
    pub async fn rule_runner_retire(
        &self,
        request: &RuleRunnerRetire,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<EnsuredContainer, Error> {
        let (_, rule) = self.built(&request.built, github, now).await?;
        let fence = self
            .rule_fence(
                &rule,
                &request.deploy_lease,
                Touches::Container(&request.container),
            )
            .await?;
        let machine = self.record().id();
        let observation = self.docker()?.observation();
        let old = observation
            .inspect_managed(&request.container, &machine)
            .await?;
        let made_by_rule = matches!(
            self.docker()?.lifecycle().admitted_by(&old.container_id).await?,
            Some(AdmittedBy::Rule { rule: made_by, .. }) if made_by == rule.rule
        );
        let replacement_routed = match old.replaced_by {
            Some(new) => observation
                .inspect_managed(&new, &machine)
                .await
                .is_ok_and(|new| new.runtime.is_running() && *new.rotation() == CopyRotation::In),
            None => false,
        };
        let wants = retire_wants(&rule, &old, made_by_rule, replacement_routed).map_err(refused)?;
        let local = self.clone().at(Call::daemon_for_operator());
        under(fence, async move {
            let mut ensured = None;
            for want in wants {
                let now = Box::pin(local.ensure_container(want, None)).await?;
                if matches!(now, EnsuredContainer::Refused { .. }) {
                    return Ok(now);
                }
                ensured = Some(now);
            }
            ensured.ok_or_else(|| refused(RuleRunnerRefusal::NotTheRules))
        })
        .await
        .map_err(Error::OperationTask)?
    }

    /// Admit a runner's step under `lease`, which must be this Server's live grant for the
    /// rule's own Environment.
    async fn rule_fence(
        &self,
        rule: &AutoDeployRule,
        lease: &DeployLease,
        touches: Touches<'_>,
    ) -> Result<Option<DeployFence>, Error> {
        if lease.environment != rule.namespace {
            return Err(Error::DeployLeaseLost);
        }
        self.clone()
            .at(Call::daemon_for_operator())
            .deploy_fence(Some(lease), touches)
            .await
    }

    /// The claims of a runner's `token` for `held`, checked before anything is written:
    /// GitHub signed it, for the rule's repository, branch, workflow and builder.
    async fn runner_token(
        &self,
        held: &HeldRule,
        token: &ployz_core::GithubToken,
        authority: &CommitAuthority,
        github: &impl Github,
        now: Timestamp,
    ) -> Result<(AutoDeployRule, ployz_core::authority::GithubClaims), Error> {
        let record = self.record();
        let cluster = record
            .membership_cluster
            .ok_or(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity))?;
        let mut budget = Budget::default();
        let trusted = record.trusted_keys();
        let charged = budget
            .charge(&held.signed, &trusted)
            .map_err(Error::RuleGrantRefused)?;
        let (rule, _) =
            verify_signature(charged, Some(cluster)).map_err(Error::RuleGrantRefused)?;
        let claims = github
            .claims(&rule, token.as_str(), authority, now)
            .await
            .map_err(Error::RuleProofRefused)?;
        Ok((rule, claims))
    }

    fn held(&self, rule: RuleId) -> Result<HeldRule, Error> {
        self.record()
            .held_rule(rule)
            .map_err(|conflict| refused(RuleRunnerRefusal::Conflict(conflict)))?
            .ok_or_else(|| refused(RuleRunnerRefusal::UnknownRule(rule)))
    }
}

/// Refuse a rule a runner brings to hold unless a key trusted now signed it, it fits, and
/// it may replace every head Servers hold for it. Runs before any token is read, so it
/// asks no one. Returns its body.
pub(crate) fn check_hold(
    record: &LocalMachineRecord,
    held: &HeldRule,
) -> Result<AutoDeployRule, Error> {
    let cluster = record
        .membership_cluster
        .ok_or(Error::RuleGrantRefused(AuthorityRefusal::NoClusterIdentity))?;
    let body = held
        .fits(cluster)
        .map_err(|refusal| refused(RuleRunnerRefusal::Install(refusal)))?;
    let mut budget = Budget::default();
    let trusted = record.trusted_keys();
    let charged = budget
        .charge(&held.signed, &trusted)
        .map_err(Error::RuleGrantRefused)?;
    verify_signature(charged, Some(cluster)).map_err(Error::RuleGrantRefused)?;
    if body.ended {
        return Err(refused(RuleRunnerRefusal::InstallEnded));
    }
    let here = record.id();
    if !body.machines.contains(&here) {
        return Err(refused(RuleRunnerRefusal::InstallElsewhere));
    }
    // Every head counts here, so a removed signer or a conflict never blocks a newer rule,
    // and Waypost admits exactly what passes.
    let heads = record.rule_heads(held.rule);
    if held.supersedes(body.generation, &heads) {
        return Ok(body);
    }
    Err(refused(RuleRunnerRefusal::Install(RuleRefusal::Older {
        held: heads
            .iter()
            .filter_map(|head| head.body().ok())
            .map(|head| head.generation)
            .max()
            .unwrap_or_default(),
        offered: body.generation,
    })))
}

/// What removing `old` asks of this Server, given whether this rule made it and whether a
/// copy this Server made to replace it runs and is routed.
fn retire_wants(
    rule: &AutoDeployRule,
    old: &ContainerObservation,
    made_by_rule: bool,
    replacement_routed: bool,
) -> Result<Vec<ContainerWant>, RuleRunnerRefusal> {
    if !of_rule(rule, old) {
        return Err(RuleRunnerRefusal::NotTheRules);
    }
    let locator = ContainerLocator::Id(old.container_id);
    let gone = |drain, anonymous_volumes| ContainerWant::Gone {
        container: locator.clone(),
        drain,
        anonymous_volumes,
    };
    Ok(match old.kind {
        // A hook that ended has done its one run.
        ContainerKind::PreDeployHook if !old.runtime.is_running() => {
            vec![gone(Drain::NONE, AnonymousVolumes::keep())]
        }
        ContainerKind::PreDeployHook => return Err(RuleRunnerRefusal::NotTheRules),
        // A copy out of routing serves nothing, such as a new copy that never came up
        // healthy. Only one this rule made goes: a person's copy coming up is theirs.
        ContainerKind::ServiceContainer
            if matches!(old.rotation(), CopyRotation::Pending | CopyRotation::Out) =>
        {
            if !made_by_rule {
                return Err(RuleRunnerRefusal::NotTheRules);
            }
            // An Out copy may still finish requests a proxy sent it.
            let drain = if *old.rotation() == CopyRotation::Out {
                Drain::DEFAULT
            } else {
                Drain::NONE
            };
            vec![gone(drain, AnonymousVolumes::keep())]
        }
        ContainerKind::ServiceContainer => {
            if !replacement_routed {
                return Err(RuleRunnerRefusal::NotReplaced);
            }
            vec![
                ContainerWant::Out {
                    container: locator.clone(),
                    allow_empty: false,
                    expect: None,
                },
                gone(Drain::DEFAULT, AnonymousVolumes::of(old, |_| true)),
            ]
        }
    })
}

/// Whether `copy` is one of `rule`'s Services in its Environment.
fn of_rule(rule: &AutoDeployRule, copy: &ContainerObservation) -> bool {
    copy.namespace == rule.namespace
        && rule
            .services
            .iter()
            .any(|service| service.name == *copy.service_name())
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
/// [`MANAGEMENT_PORT`] on its public IP and each endpoint it advertises. This Server's
/// identity is its own key's; another's is what it published to the live view, `None`
/// until this Server has heard it.
fn rule_machines(
    record: &LocalMachineRecord,
    live: Option<&crate::owners::ViewedMachines>,
    rule: &AutoDeployRule,
) -> Vec<RuleMachine> {
    let identity = |machine: &ployz_core::Machine| {
        if machine.id == record.id() {
            return Some(record.management_secret().public_key());
        }
        machine.runtime.management_identity.or_else(|| {
            live?
                .observations
                .iter()
                .find(|observed| observed.id == machine.id)?
                .runtime
                .management_identity
        })
    };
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
            ips.sort_unstable();
            ips.dedup();
            RuleMachine {
                id: machine.id,
                management_identity: identity(machine),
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
