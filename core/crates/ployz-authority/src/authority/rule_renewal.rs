//! The automatic deploy rules a Deploy signs beside its versions, drafted by the client that
//! signs from the rules the Servers hold. A push deploys the settings its rule approves, so a
//! Deploy that changes a covered Service signs the rule again, or the next push would put the
//! old settings back.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    Births, PlannedVolumes, RuleId,
    canonical::Timestamp,
    keys::{Signed, SignerKey},
    rule::{AutoDeployRule, Builder, RuleService, SealedDigest, template},
    rule_draft::{
        RuleBasis, RuleDraftError, RuleSourceView, RuleSummary, RuleTerms, renewed_platform,
    },
};
use crate::config::ServiceBuildConfig;
use crate::{
    MachineId, Namespace, RequestedServiceSpec, ResolvedServiceSpec, SealedRecord,
    SealingPublicKey, ServiceName, pending_image,
};

/// A signed rule with the spec each Service of it deploys as, which a Server holds together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RuleInstall {
    pub rule: Signed<AutoDeployRule>,
    pub templates: BTreeMap<ServiceName, RequestedServiceSpec>,
}

/// Where a Service added from GitHub builds from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(rename = "GithubServiceSource")]
pub struct ServiceSource {
    /// `owner/name`, as the person read it.
    pub repository: String,
    #[ts(type = "number")]
    pub repository_id: u64,
    /// GitHub's ID of the repository's owner.
    #[ts(type = "number")]
    pub owner_id: u64,
    pub branch: String,
    /// The folder it builds, from the top of the repository.
    pub root_dir: String,
    pub build: ServiceBuildConfig,
}

/// A Service added from GitHub that no build has shipped yet.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AddedFromGithub {
    pub spec: RequestedServiceSpec,
    pub source: ServiceSource,
}

/// What the rules a Deploy signs are drafted from.
#[derive(Clone, Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RulesAsked {
    /// Every rule any Server holds, ended ones too: the newest generation of each counts.
    pub held: Vec<RuleInstall>,
    /// Every Server of the Cluster.
    pub machines: Vec<MachineId>,
    /// What the Environment's Services run now, once per distinct spec, newest first.
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<ResolvedServiceSpec>>")]
    pub running: Vec<ResolvedServiceSpec>,
    /// The Services the Deploy removes.
    #[serde(default)]
    #[ts(optional, as = "Option<BTreeSet<ServiceName>>")]
    pub removed: BTreeSet<ServiceName>,
    #[serde(default)]
    #[ts(optional, as = "Option<Vec<AddedFromGithub>>")]
    pub added: Vec<AddedFromGithub>,
    /// 128 random bits from the signer, which a new rule's ID comes from.
    pub seed: RuleId,
}

/// A rule to sign, the specs it goes to the Servers with, and what the person reads of it.
#[derive(Clone, Debug)]
pub struct RuleToSign {
    pub rule: AutoDeployRule,
    pub templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    pub summary: RuleSummary,
}

impl RulesAsked {
    /// The rules a Deploy that lands `landing` in `namespace` signs beside its versions, one
    /// per repository and branch:
    ///
    /// - the next generation of each live rule that covers a Service whose settings the Deploy
    ///   changes or places on a Server the rule doesn't name, or that it removes. One left
    ///   covering nothing ends.
    /// - the rule each of `added` ships under: the live one of its branch, now covering it
    ///   too, else a rule of its own. Adding to a branch whose rule a person ended covers the
    ///   added Services alone.
    ///
    /// A new image alone signs no rule, since a push replaces it anyway. An ended rule stays
    /// ended. A Service the Deploy leaves alone keeps the settings it runs with.
    ///
    /// # Errors
    /// Returns a [`RuleDraftError`] naming what keeps a Service from its rule.
    pub fn draft(
        &self,
        (cluster, namespace): (SealingPublicKey, &Namespace),
        landing: &[RequestedServiceSpec],
        (issued_at, signer): (Timestamp, SignerKey),
    ) -> Result<Vec<RuleToSign>, RuleDraftError> {
        let machines: BTreeSet<MachineId> = self.machines.iter().copied().collect();
        let machines: Vec<MachineId> = machines.into_iter().collect();
        let mut added: BTreeMap<(u64, String), Vec<&AddedFromGithub>> = BTreeMap::new();
        for service in &self.added {
            let source = &service.source;
            (added
                .entry((source.repository_id, source.branch.clone()))
                .or_default())
            .push(service);
        }
        let terms = |source: &ServiceSource, kept: Option<&AutoDeployRule>, new_rule| RuleTerms {
            cluster,
            machines: machines.clone(),
            owner_id: source.owner_id,
            builder: Builder::pinned(),
            platform: renewed_platform(kept),
            new_rule,
            issued_at,
            signer,
        };
        let mut rules = Vec::new();
        for (held, kept) in self.newest(cluster, namespace) {
            let adding = (kept.source.github())
                .and_then(|github| added.remove(&(github.repository_id, github.branch.clone())));
            let renewed = match kept.ended {
                true => Renewed::default(),
                false => self.renewed((&kept, &held.templates), landing)?,
            };
            if adding.is_none() && !renewed.changed {
                continue;
            }
            let mut basis = basis(namespace, vec![held.rule.clone()], adding.as_deref());
            let mut rule = match adding.as_deref() {
                Some(adding @ [first, ..]) => {
                    let terms = terms(&first.source, Some(&kept), kept.rule);
                    AutoDeployRule::draft(&mut basis, &names(adding), terms)?
                }
                _ => AutoDeployRule {
                    generation: kept.generation + 1,
                    machines: machines.clone(),
                    services: Vec::new(),
                    issued_at,
                    signer,
                    proposal: None,
                    ..kept
                },
            };
            rule.services.extend(renewed.services);
            rule.services
                .sort_by(|left, right| left.name.cmp(&right.name));
            rule.ended = rule.services.is_empty();
            basis.target.extend(renewed.specs);
            rules.push(RuleToSign::of(rule, basis));
        }
        for (adding, index) in added.into_values().zip(0_u8..) {
            let Some(first) = adding.first() else {
                continue;
            };
            let mut basis = basis(namespace, Vec::new(), Some(&adding));
            let mut id = *self.seed.as_bytes();
            id[0] ^= index;
            let terms = terms(&first.source, None, RuleId::from_bytes(id));
            let rule = AutoDeployRule::draft(&mut basis, &names(&adding), terms)?;
            rules.push(RuleToSign::of(rule, basis));
        }
        Ok(rules)
    }

    /// The newest generation of each rule held for pushes to a branch in `namespace`, a live
    /// one before an ended one of the same branch.
    fn newest(
        &self,
        cluster: SealingPublicKey,
        namespace: &Namespace,
    ) -> Vec<(&RuleInstall, AutoDeployRule)> {
        let mut newest: BTreeMap<RuleId, (&RuleInstall, AutoDeployRule)> = BTreeMap::new();
        for install in &self.held {
            let Ok(rule) = install.rule.open() else {
                continue;
            };
            if rule.cluster == cluster
                && rule.namespace == *namespace
                && rule.preview.is_none()
                && rule.source.github().is_some()
                && (newest.get(&rule.rule))
                    .is_none_or(|(_, held)| held.generation < rule.generation)
            {
                newest.insert(rule.rule, (install, rule));
            }
        }
        let mut newest: Vec<_> = newest.into_values().collect();
        newest.sort_by_key(|(_, rule)| rule.ended);
        newest
    }

    /// What the next generation of the live rule `kept` approves for the Services it already
    /// covers, but those the Deploy removes or `added` names again.
    fn renewed(
        &self,
        (kept, templates): (
            &AutoDeployRule,
            &BTreeMap<ServiceName, RequestedServiceSpec>,
        ),
        landing: &[RequestedServiceSpec],
    ) -> Result<Renewed, RuleDraftError> {
        let gone = |name: &ServiceName| {
            self.removed.contains(name) || self.added.iter().any(|added| added.spec.name == *name)
        };
        let mut renewed = Renewed::default();
        for service in &kept.services {
            let name = &service.name;
            if gone(name) || service.image_from.as_ref().is_some_and(gone) {
                renewed.changed = true;
                continue;
            }
            let lands = landing.iter().find(|spec| spec.name == *name);
            let spec = templated(match lands {
                Some(spec) => spec.clone(),
                None => self.runs((kept, service), templates.get(name))?,
            });
            let approved = approved(service, &spec, &kept.namespace)?;
            if lands.is_some() {
                renewed.changed |= approved != *service
                    || !(self.machines.iter()).all(|machine| kept.machines.contains(machine));
            }
            renewed.services.push(approved);
            renewed.specs.push(spec);
        }
        Ok(renewed)
    }

    /// What a covered Service the Deploy leaves alone runs. An older client may have changed
    /// it without signing the rule, so the rule's own spec counts only while a copy runs it,
    /// or none runs.
    fn runs(
        &self,
        (rule, service): (&AutoDeployRule, &RuleService),
        held: Option<&RequestedServiceSpec>,
    ) -> Result<RequestedServiceSpec, RuleDraftError> {
        let mut newest = None;
        for spec in self.running.iter().filter(|spec| spec.name == service.name) {
            let spec = spec.to_requested();
            if template(&spec, &rule.namespace)? == service.template {
                newest = None;
                break;
            }
            newest = newest.or(Some(spec));
        }
        (newest.or_else(|| held.cloned()))
            .ok_or_else(|| RuleDraftError::NotSaved(service.name.clone()))
    }
}

/// The Services a rule's next generation keeps, and whether it must be signed for them.
#[derive(Default)]
struct Renewed {
    services: Vec<RuleService>,
    specs: Vec<RequestedServiceSpec>,
    changed: bool,
}

impl RuleToSign {
    /// `rule` as drafted from `basis`, whose target holds the spec of each Service it names.
    fn of(rule: AutoDeployRule, basis: RuleBasis) -> Self {
        Self {
            summary: rule.summary(&basis),
            rule,
            templates: (basis.target.into_iter())
                .map(|spec| (spec.name.clone(), spec))
                .collect(),
        }
    }
}

/// What `service` approves once it deploys as `spec`: its settings, and the variables its
/// build reads.
fn approved(
    service: &RuleService,
    spec: &RequestedServiceSpec,
    namespace: &Namespace,
) -> Result<RuleService, RuleDraftError> {
    let policy = (service.policy.clone()).map(|policy| policy.reading(spec));
    let secrets = match policy {
        Some(_) => SealedRecord::of(spec)?
            .map(|record| SealedDigest::of(&record))
            .transpose()?,
        None => None,
    };
    Ok(RuleService {
        template: template(spec, namespace)?,
        policy,
        secrets,
        ..service.clone()
    })
}

/// `spec` as a rule's Server holds it: each push fills the image, and its Volumes go by the
/// names it declares, since a spec's wire carries no scope.
fn templated(mut spec: RequestedServiceSpec) -> RequestedServiceSpec {
    spec.container.image = pending_image(&spec.name);
    spec.mount_graph.unscope();
    spec
}

fn names(added: &[&AddedFromGithub]) -> Vec<ServiceName> {
    (added.iter())
        .map(|added| added.spec.name.clone())
        .collect()
}

fn basis(
    namespace: &Namespace,
    rules: Vec<Signed<AutoDeployRule>>,
    added: Option<&[&AddedFromGithub]>,
) -> RuleBasis {
    let added = added.unwrap_or_default();
    RuleBasis {
        namespace: namespace.clone(),
        rules,
        sources: (added.iter())
            .map(|AddedFromGithub { spec, source }| RuleSourceView {
                service: spec.name.clone(),
                repository: source.repository.clone(),
                repository_id: source.repository_id,
                branch: Some(source.branch.clone()),
                root_dir: match source.root_dir.trim_matches('/') {
                    "" => ".".to_owned(),
                    folder => folder.to_owned(),
                },
                build: source.build.clone(),
                shared_by: Vec::new(),
                paused: None,
                auto_deploy: None,
            })
            .collect(),
        images: Vec::new(),
        target: added
            .iter()
            .map(|added| templated(added.spec.clone()))
            .collect(),
        volumes: PlannedVolumes::new(),
        minted: Births::new(),
    }
}

#[cfg(test)]
#[path = "rule_renewal_tests.rs"]
mod tests;
