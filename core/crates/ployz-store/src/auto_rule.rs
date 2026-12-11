use std::collections::{BTreeMap, BTreeSet};

use ployz_core::authority::{
    AutoDeployRule, Births, BuildPolicy, PinnedService, PlannedVolumes, RuleBasis, RuleId,
    RuleSource, SealedDigest, Signed, Timestamp,
    rule::{preview_template, template},
    rule_draft::{RuleImageView, RuleSourceView},
    version_draft::{SourceNeed, source_need},
};
use ployz_core::config::{
    SavedEnvironmentIntent, SavedServiceIntent, ServiceSource, canonicalize_environment_intent,
};
use ployz_core::{Namespace, RequestedServiceSpec, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::id::{BranchName, RepositoryId};
use crate::storage::Tx;
use crate::{Actor, EnvironmentId, EnvironmentRef, EnvironmentSummary, Trusted, error, scope};

/// Keep the generation a Device or passkey signed to turn an Environment's rule off. Cloud
/// checks only that it fits the Environment; the Machines check the signature. A rule that
/// deploys is signed with a Save or a Deploy, which carries it as [`SavedRule`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ApproveRule {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[ts(as = "Signed<AutoDeployRule>")]
    pub rule: Box<Signed<AutoDeployRule>>,
    /// The births the approval minted for Volumes its Services mount first, by the name
    /// their specs declare each under. The Store records them, so every push's specs
    /// carry them.
    #[serde(default, skip_serializing_if = "Births::is_empty")]
    #[ts(optional, as = "Option<Births>")]
    pub births: Births,
}

/// The rule a Save's or Deploy's tap signed, kept in its own transaction once it saved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SavedRule {
    #[ts(as = "Signed<AutoDeployRule>")]
    pub rule: Box<Signed<AutoDeployRule>>,
    /// As [`ApproveRule::births`].
    #[serde(default, skip_serializing_if = "Births::is_empty")]
    #[ts(optional, as = "Option<Births>")]
    pub births: Births,
    /// The rule kept for the same branch or repository when the tap read the Save, none
    /// when there was none. A Save that finds another kept refuses, as a stale review does,
    /// and saves nothing.
    pub prior: Option<RulePrior>,
    /// The next generation of each other kept rule that gives up a Service to `rule`, each
    /// signed in the same tap, so no Service stands under two rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<Signed<AutoDeployRule>>>")]
    pub withdrawals: Vec<Signed<AutoDeployRule>>,
}

/// One generation of a rule.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RulePrior {
    pub rule: RuleId,
    #[ts(type = "number")]
    pub generation: u64,
}

/// An Environment's rules, and what a Device needs to sign their next generations.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RuleQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
    /// Read what a Save would save, staged changes included, rather than the latest Saved
    /// revision, with the review version that Save names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub staged: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct RuleView {
    pub environment: EnvironmentSummary,
    /// The Namespace its Deployments run in.
    pub namespace: Namespace,
    /// Each rule a Device or a passkey last signed, ended or not: one per branch and one
    /// per registry repository.
    #[serde(default)]
    pub rules: Vec<Signed<AutoDeployRule>>,
    /// Each Saved Service that builds from a GitHub repository.
    pub sources: Vec<RuleSourceView>,
    /// Each Saved Service that runs a registry's image, which a registry rule deploys.
    #[serde(default)]
    pub images: Vec<RuleImageView>,
    /// The latest Saved revision lowered as a push's Deployment would: the settings a
    /// rule approves, less each built image.
    pub target: Vec<RequestedServiceSpec>,
    /// Services a live rule covers whose Saved settings it no longer approves.
    pub changed: Vec<ServiceName>,
    /// The source of each live rule whose next push or image would be held back.
    #[serde(default)]
    pub held: Vec<RuleSource>,
    /// The latest Saved revision's Volumes, by the name `target` declares each under.
    #[serde(default)]
    pub volumes: PlannedVolumes,
    /// For a staged read, the review version a Save of what it read names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RuleLine {
    /// `pushes to acme/web:main` or `images from ghcr.io/acme/web`.
    pub from: String,
    pub services: Vec<ServiceName>,
    pub state: RuleState,
    pub issued_at: Timestamp,
}

/// Whether a rule deploys: on, waiting for the next deploy because a Service it covers
/// changed since it was signed, or revoked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleState {
    On,
    WaitsForDeploy,
    Revoked,
}

impl RuleState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::WaitsForDeploy => "waits for deploy",
            Self::Revoked => "revoked",
        }
    }
}

impl RuleView {
    /// What a rule is drafted from.
    #[must_use]
    pub fn basis(&self) -> RuleBasis {
        RuleBasis {
            namespace: self.namespace.clone(),
            rules: self.rules.clone(),
            sources: self.sources.clone(),
            images: self.images.clone(),
            target: self.target.clone(),
            volumes: self.volumes.clone(),
            minted: Births::new(),
        }
    }

    #[must_use]
    pub fn own(&self) -> Vec<AutoDeployRule> {
        (self.basis().kept().into_iter())
            .filter(|kept| kept.preview.is_none() && kept.namespace == self.namespace)
            .collect()
    }

    #[must_use]
    pub fn listed(&self) -> Vec<RuleLine> {
        (self.own().into_iter())
            .map(|kept| RuleLine {
                from: match &kept.source {
                    RuleSource::Github(github) => {
                        format!("pushes to {}:{}", github.repository, github.branch)
                    }
                    RuleSource::Registry(registry) => format!("images from {}", registry.name()),
                },
                state: match kept.ended {
                    true => RuleState::Revoked,
                    false if self.held.contains(&kept.source) => RuleState::WaitsForDeploy,
                    false => RuleState::On,
                },
                services: kept
                    .services
                    .into_iter()
                    .map(|service| service.name)
                    .collect(),
                issued_at: kept.issued_at,
            })
            .collect()
    }

    /// What a Deploy of this read does to automatic deploys when it signs the rule
    /// with its versions, or `None` when it signs none: no Service's push deploys from a
    /// branch, the kept rule already approves it, it is ended, or it deploys a
    /// registry's images, which only the dashboard approves.
    #[must_use]
    pub fn signs(&self) -> Option<RuleChange> {
        let basis = self.basis();
        match source_need(&basis) {
            SourceNeed::None => None,
            SourceNeed::Servers => Some(RuleChange::Renews),
            SourceNeed::Rule if basis.kept().iter().any(|kept| !kept.ended) => {
                Some(RuleChange::Widens)
            }
            SourceNeed::Rule => Some(RuleChange::Creates),
        }
    }
}

/// Why a CI or agent key's deploy that turns on or widens automatic deploys waits for a
/// person: only a person signs a rule.
pub const ONLY_A_PERSON_SIGNS_RULES: &str = "This turns on automatic deploys, and only a person \
     can: they approve this deploy by link, or turn on Deploy every push once in Ployz Cloud.";

/// What signing a rule with a Deploy does to automatic deploys.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleChange {
    /// Turns them on: every push to the branch builds and deploys.
    Creates,
    /// Approves settings or Services the kept rule doesn't.
    Widens,
    /// Names Servers the kept rule doesn't, and approves nothing new.
    Renews,
}

impl RuleChange {
    /// Whether it lets pushes deploy something no rule let them before.
    #[must_use]
    pub const fn widens(self) -> bool {
        matches!(self, Self::Creates | Self::Widens)
    }
}

pub(crate) fn stored(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Vec<Signed<AutoDeployRule>>, RpcError> {
    let rows = tx.query(
        "SELECT rule FROM config_auto_deploy_rules WHERE environment_id = ?1 ORDER BY rule_id",
        &[environment.as_str().into()],
    )?;
    if rows.is_empty() {
        return Ok(crate::pull_request::preview::rule(tx, environment)?
            .into_iter()
            .collect());
    }
    rows.iter()
        .map(|row| row.json(0, "Automatic deploy rule"))
        .collect()
}

pub(crate) fn kept(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
) -> Result<Vec<AutoDeployRule>, RpcError> {
    Ok(stored(tx, environment)?.iter().filter_map(opened).collect())
}

/// `rule`'s terms. A kept rule that won't open counts as no rule: nothing it would
/// allow or hold back applies.
pub(crate) fn opened(rule: &Signed<AutoDeployRule>) -> Option<AutoDeployRule> {
    rule.open().ok()
}

pub(crate) fn naming<'a>(
    rules: &'a [AutoDeployRule],
    service: &ServiceName,
) -> Option<&'a AutoDeployRule> {
    let names = |rule: &&AutoDeployRule| rule.service(service).is_some();
    (rules.iter().filter(names))
        .find(|rule| !rule.ended)
        .or_else(|| rules.iter().rev().find(names))
}

fn signed_key(signed: &Signed<AutoDeployRule>) -> Option<(AutoDeployRule, String)> {
    let rule = opened(signed)?;
    let key = source_key(&rule);
    Some((rule, key))
}

fn source_key(rule: &AutoDeployRule) -> String {
    match &rule.source {
        RuleSource::Github(github) => format!("github:{}:{}", github.repository_id, github.branch),
        RuleSource::Registry(registry) => format!("registry:{}", registry.name()),
    }
}

pub(crate) fn move_kept_rules_to_rule_ids(tx: &mut dyn Tx) -> Result<(), RpcError> {
    let rows = tx.query(
        "SELECT environment_id, rule, generation, ended FROM config_auto_deploy_rule",
        &[],
    )?;
    for row in &rows {
        let signed: Signed<AutoDeployRule> = row.json(1, "Automatic deploy rule")?;
        let Some((rule, source)) = signed_key(&signed) else {
            continue;
        };
        tx.execute(
            "INSERT INTO config_auto_deploy_rules \
             (environment_id, rule_id, source, rule, generation, ended) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            &[
                row.text(0)?.into(),
                rule.rule.to_string().as_str().into(),
                source.as_str().into(),
                row.text(1)?.into(),
                row.number::<i64>(2, "generation")?.into(),
                row.number::<i64>(3, "ended")?.into(),
            ],
        )?;
    }
    Ok(())
}

pub(crate) fn end(tx: &mut dyn Tx, who: &Actor, c: &ApproveRule) -> Result<RuleView, RpcError> {
    if opened(&c.rule).is_some_and(|rule| !rule.ended) {
        return Err(error::invalid(RULE_APPROVE_GONE, json!({})));
    }
    let environment = scope::lock(tx, who, &c.environment)?;
    let kept = kept(tx, &environment.summary.id)?;
    let ends_kept = opened(&c.rule).is_some_and(|rule| next_of(&kept, &rule));
    if !ends_kept {
        return Err(error::conflict(
            "The rule changed since this page loaded. Reload.",
            json!({}),
        ));
    }
    keep(tx, who, &environment, (&c.rule, &c.births))?;
    view_of(tx, who, &environment, None, false)
}

fn next_of(kept: &[AutoDeployRule], rule: &AutoDeployRule) -> bool {
    kept.iter().any(|kept| {
        kept.rule == rule.rule
            && !kept.ended
            && kept.generation.checked_add(1) == Some(rule.generation)
    })
}

/// What an older CLI's `ployz github rule approve` is told, and this one's hidden verb.
pub const RULE_APPROVE_GONE: &str = "ployz github rule approve is gone. Deploy from Ployz Cloud or with ployz deploy to approve automatic deploys.";

pub(crate) fn keep_saved(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &scope::Environment,
    saved: &SavedRule,
) -> Result<(), RpcError> {
    let rules = self::kept(tx, &environment.summary.id)?;
    let signed = opened(&saved.rule);
    let source = signed.as_ref().map(source_key);
    let kept = (rules.iter())
        .find(|kept| Some(source_key(kept)) == source)
        .cloned();
    let prior = kept.as_ref().map(|kept| RulePrior {
        rule: kept.rule,
        generation: kept.generation,
    });
    let withdrawn = saved.withdrawals.iter().all(|withdrawal| {
        opened(withdrawal).is_some_and(|withdrawal| next_of(&rules, &withdrawal))
    });
    if prior != saved.prior || !withdrawn {
        let message = match (&kept, opened(&saved.rule)) {
            (Some(kept), Some(signed)) if kept.ended => {
                let names: Vec<&str> = (signed.services.iter())
                    .map(|service| service.name.as_str())
                    .collect();
                let them = if names.len() == 1 { "it" } else { "them" };
                format!(
                    "Automatic deploys were revoked for {}. Deploy again to approve {them}.",
                    names.join(", ")
                )
            }
            _ => {
                "Automatic deploys changed since you looked. Check them, then try again.".to_owned()
            }
        };
        return Err(error::conflict(message, json!({})));
    }
    keep(tx, who, environment, (&saved.rule, &saved.births))?;
    for withdrawal in &saved.withdrawals {
        keep(tx, who, environment, (withdrawal, &Births::new()))?;
    }
    one_rule_each(tx, &environment.summary.id)
}

fn one_rule_each(tx: &mut dyn Tx, environment: &EnvironmentId) -> Result<(), RpcError> {
    let live: Vec<AutoDeployRule> = (kept(tx, environment)?.into_iter())
        .filter(|rule| !rule.ended && rule.preview.is_none())
        .collect();
    for (index, rule) in live.iter().enumerate() {
        let twice = (rule.services.iter()).find(|service| {
            (live.iter().skip(index + 1)).any(|other| other.service(&service.name).is_some())
        });
        if let Some(service) = twice {
            return Err(error::conflict(
                format!(
                    "{} is approved under two automatic deploy rules. Check them, then try again.",
                    service.name
                ),
                json!({ "service": service.name }),
            ));
        }
    }
    Ok(())
}

fn keep(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &scope::Environment,
    (signed, births): (&Signed<AutoDeployRule>, &Births),
) -> Result<(), RpcError> {
    let id = environment.summary.id.clone();
    let rule = signed
        .open()
        .map_err(|_| error::invalid("The rule isn't a signed automatic deploy rule", json!({})))?;
    let namespace = crate::deployment::reserve_namespace(tx, who, &environment.summary)?;
    if rule.namespace != namespace {
        return Err(error::invalid(
            "The rule is for another environment's namespace",
            json!({ "namespace": namespace }),
        ));
    }
    if !births.is_empty() {
        let saved = crate::review::latest_saved(tx, &id)?.ok_or_else(|| {
            error::invalid(
                "This environment has no saved settings for the rule's new volumes. Save, then approve again.",
                json!({}),
            )
        })?;
        crate::volume::birth::record(tx, (&id, &namespace), &saved.intent, births)?;
    }
    let source = source_key(&rule);
    for kept in kept(tx, &id)? {
        if kept.rule == rule.rule && kept.generation >= rule.generation {
            return Err(error::conflict(
                "A newer approval of this rule is already kept. Approve it again.",
                json!({ "generation": kept.generation }),
            ));
        }
        if kept.rule != rule.rule && source_key(&kept) == source {
            return Err(error::conflict(
                "Automatic deploys changed since you looked. Check them, then try again.",
                json!({}),
            ));
        }
    }
    let text =
        serde_json::to_string(signed).map_err(|_| error::corrupt("Automatic deploy rule"))?;
    let generation = i64::try_from(rule.generation)
        .map_err(|_| error::invalid("The rule's generation is too large", json!({})))?;
    let rule_id = rule.rule.to_string();
    tx.execute(
        "DELETE FROM config_auto_deploy_rules WHERE environment_id = ?1 AND rule_id = ?2",
        &[id.as_str().into(), rule_id.as_str().into()],
    )?;
    tx.execute(
        "INSERT INTO config_auto_deploy_rules \
         (environment_id, rule_id, source, rule, generation, ended) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        &[
            id.as_str().into(),
            rule_id.as_str().into(),
            source.as_str().into(),
            text.as_str().into(),
            generation.into(),
            i64::from(rule.ended).into(),
        ],
    )?;
    tracing::info!(
        environment = %id,
        rule = %rule.rule,
        generation = rule.generation,
        ended = rule.ended,
        "kept an automatic deploy rule"
    );
    Ok(())
}

pub(crate) fn view(
    tx: &mut dyn Tx,
    who: &Actor,
    trusted: &Trusted,
    q: &RuleQuery,
) -> Result<RuleView, RpcError> {
    let environment = scope::environment(tx, who, &q.environment)?;
    view_of(tx, who, &environment, Some(trusted), q.staged)
}

pub(crate) struct RuleContext<'a> {
    pub(crate) namespace: Namespace,
    pub(crate) saved: Option<&'a SavedEnvironmentIntent>,
    pub(crate) version: Option<String>,
    pub(crate) policies: &'a std::collections::BTreeMap<String, crate::policy::Policy>,
    pub(crate) include_target: bool,
}

fn view_of(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &scope::Environment,
    trusted: Option<&Trusted>,
    staged: bool,
) -> Result<RuleView, RpcError> {
    let id = &environment.summary.id;
    let namespace = crate::deployment::namespace(tx, who, &environment.summary)?;
    let (saved, version) = match staged {
        true => {
            let version = crate::review::review(tx, environment)?.view.version;
            let working = canonicalize_environment_intent(environment.working.clone());
            (Some(working), Some(version))
        }
        false => (
            crate::review::latest_saved(tx, id)?.map(|saved| saved.intent),
            None,
        ),
    };
    let policies = crate::policy::load_all(tx, id)?;
    view_with(
        tx,
        who,
        environment,
        trusted,
        RuleContext {
            namespace,
            saved: saved.as_ref(),
            version,
            policies: &policies,
            include_target: true,
        },
    )
}

pub(crate) fn view_with(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &scope::Environment,
    trusted: Option<&Trusted>,
    ctx: RuleContext<'_>,
) -> Result<RuleView, RpcError> {
    let RuleContext {
        namespace,
        saved,
        version,
        policies,
        include_target,
    } = ctx;
    let id = &environment.summary.id;
    let rules = stored(tx, id)?;
    let kept: Vec<AutoDeployRule> = rules.iter().filter_map(opened).collect();
    let has_live_rule = kept.iter().any(|rule| !rule.ended);
    let mut sources = saved.map(sources).unwrap_or_default();
    let mut images = saved.map(images).unwrap_or_default();
    // Without `include_target` and with no live rules, `changed`, `held`, and `approved` are empty
    // and every Image/Git Service in `saved` lowers to `target`, so skip lowering all Services.
    let needs_target = include_target || has_live_rule;
    let target = match (trusted, saved) {
        (Some(trusted), Some(saved)) if needs_target => crate::deployment::query::saved_target_in(
            tx,
            who,
            trusted,
            (environment, saved),
            &[],
            namespace.clone(),
        )?,
        _ => Vec::new(),
    };
    let default_policy = crate::policy::Policy::default();
    let policy_of = |service_id: &str| policies.get(service_id).unwrap_or(&default_policy);
    let mut changed_all = Vec::new();
    let mut held_branches = Vec::new();
    let mut held_rules = Vec::new();
    if let Some(saved) = saved.filter(|_| !target.is_empty()) {
        for rule in kept.iter().filter(|rule| !rule.ended) {
            let ships = following_with_policies(saved, &sources, rule, &policy_of);
            let mut held = changed(rule, &namespace, &target, &sources, &ships);
            if rule.source.registry().is_some() {
                let approves = approved(rule, &namespace, saved, &target);
                for service in &rule.services {
                    if !approves.contains(&service.name) && !held.contains(&service.name) {
                        held.push(service.name.clone());
                    }
                }
            }
            if !held.is_empty() {
                held_rules.push(rule.source.clone());
            }
            if let Some(github) = rule.source.github().filter(|_| !held.is_empty()) {
                held_branches.push((github.repository_id, github.branch.clone()));
            }
            for service in held {
                if !changed_all.contains(&service) {
                    changed_all.push(service);
                }
            }
        }
    }
    changed_all.sort();
    let volumes = match saved {
        Some(saved) if include_target => crate::volume::birth::planned(tx, id, saved)?,
        _ => PlannedVolumes::new(),
    };
    if let (Some(_), Some(saved)) = (trusted, saved)
        && (!needs_target || !target.is_empty())
    {
        let target_names: BTreeSet<&ServiceName> = target.iter().map(|spec| &spec.name).collect();
        let approved: BTreeSet<ServiceName> = if target.is_empty() {
            BTreeSet::new()
        } else {
            approved_by(&kept, &namespace, saved, &target)
                .into_iter()
                .collect()
        };
        let services_by_dns: BTreeMap<&ServiceName, &SavedServiceIntent> = saved
            .services
            .iter()
            .map(|service| (&service.config.private_dns, service))
            .collect();
        for view in &mut images {
            if needs_target && !target_names.contains(&view.service) {
                continue;
            }
            let Some(service) = services_by_dns.get(&view.service) else {
                continue;
            };
            let follows =
                crate::tag_follow::followed_tag_with_policy(service, policy_of(&service.id))
                    .is_some();
            view.paused = Some(follows && !approved.contains(&view.service));
        }
        for view in &mut sources {
            if needs_target && !target_names.contains(&view.service) {
                continue;
            }
            let Some(service) = services_by_dns.get(&view.service) else {
                continue;
            };
            let follows = policy_of(&service.id).follows(&service.config.source);
            let held = (held_branches.iter()).any(|(repository_id, branch)| {
                *repository_id == view.repository_id
                    && view.branch.as_deref() == Some(branch.as_str())
            });
            view.paused = Some(follows && (held || !approved.contains(&view.service)));
            view.auto_deploy = Some(follows);
        }
    }
    Ok(RuleView {
        environment: environment.summary.clone(),
        namespace,
        rules,
        sources,
        images,
        target: if include_target { target } else { Vec::new() },
        changed: changed_all,
        held: held_rules,
        volumes,
        version,
    })
}

/// The repository and branch whose pushes `rule` approves; none when it names one GitHub
/// couldn't have, so no push is its.
pub(crate) fn branch(rule: &AutoDeployRule) -> Option<(RepositoryId, BranchName)> {
    let github = rule.source.github()?;
    Some((
        RepositoryId::parse(github.repository_id).ok()?,
        BranchName::parse(github.branch.as_str()).ok()?,
    ))
}

/// The Services a push of `rule`'s branch ships as following it: each Saved Service
/// that tracks the branch and deploys on push, as a push's hold counts them. A
/// Service among them the rule doesn't cover holds the push, so the view shows it too.
fn following_with_policies<'a>(
    saved: &SavedEnvironmentIntent,
    sources: &[RuleSourceView],
    rule: &AutoDeployRule,
    policy_of: &impl Fn(&str) -> &'a crate::policy::Policy,
) -> Vec<ServiceName> {
    let Some((repository, branch)) = branch(rule) else {
        return Vec::new();
    };
    let mut ships = Vec::new();
    for service in &saved.services {
        if crate::git::tracks(service, repository, &branch)
            && policy_of(&service.id).follows(&service.config.source)
        {
            ships.push(service.config.private_dns.clone());
        }
    }
    with_image_runners(sources, ships)
}

pub(crate) fn with_image_runners(
    sources: &[RuleSourceView],
    mut ships: Vec<ServiceName>,
) -> Vec<ServiceName> {
    let shared: Vec<ServiceName> = (sources.iter())
        .filter(|source| ships.contains(&source.service))
        .flat_map(|source| source.shared_by.iter().cloned())
        .collect();
    for service in shared {
        if !ships.contains(&service) {
            ships.push(service);
        }
    }
    ships
}

pub(crate) fn sources(saved: &SavedEnvironmentIntent) -> Vec<RuleSourceView> {
    let shared_by = |built: &SavedServiceIntent| {
        (saved.services.iter())
            .filter(|other| other.config.source.image_from() == Some(built.lineage_id.as_str()))
            .map(|other| other.config.private_dns.clone())
            .collect()
    };
    saved
        .services
        .iter()
        .filter_map(|service| match &service.config.source {
            ServiceSource::Git {
                repository,
                repository_id,
                root_dir,
                branch,
                ..
            } => Some(RuleSourceView {
                service: service.config.private_dns.clone(),
                repository: repository.clone(),
                repository_id: *repository_id,
                branch: crate::git::branch_name(branch).map(str::to_owned),
                root_dir: root_dir.clone(),
                build: service.config.build.clone(),
                shared_by: shared_by(service),
                paused: None,
                auto_deploy: None,
            }),
            ServiceSource::Image { .. }
            | ServiceSource::Empty { .. }
            | ServiceSource::ImageFrom { .. } => None,
        })
        .collect()
}

/// Each Saved Service that runs a registry's image rather than one Ployz builds.
pub(crate) fn images(saved: &SavedEnvironmentIntent) -> Vec<RuleImageView> {
    saved
        .services
        .iter()
        .filter_map(|service| match &service.config.source {
            ServiceSource::Image { image, .. } if !ployz_core::is_built_image(image) => Some(
                RuleImageView::new(service.config.private_dns.clone(), image.clone()),
            ),
            ServiceSource::Image { .. }
            | ServiceSource::Git { .. }
            | ServiceSource::Empty { .. }
            | ServiceSource::ImageFrom { .. } => None,
        })
        .collect()
}

/// The Services `rule` approves as `saved` stands, lowered to `target` in `namespace`:
/// each it covers that still builds from its repository and branch, with the settings
/// and build policy it signed. A person's Deploy builds these under the rule. For a
/// registry rule, each it covers whose Saved image is in its repository, with the settings
/// it signed; a Deploy runs these under the rule once the image names a digest.
pub(crate) fn approved(
    rule: &AutoDeployRule,
    namespace: &Namespace,
    saved: &SavedEnvironmentIntent,
    target: &[RequestedServiceSpec],
) -> Vec<ServiceName> {
    if rule.preview.is_some() {
        let sources = sources(saved);
        return (target.iter())
            .filter(|spec| previews_approve(rule, namespace, &sources, spec))
            .map(|spec| spec.name.clone())
            .collect();
    }
    if let RuleSource::Registry(source) = &rule.source {
        let changed = changed(rule, namespace, target, &[], &[]);
        let basis = RuleBasis {
            namespace: namespace.clone(),
            rules: Vec::new(),
            sources: Vec::new(),
            images: images(saved),
            target: Vec::new(),
            volumes: PlannedVolumes::new(),
            minted: Births::new(),
        };
        return basis
            .image_services(source)
            .into_iter()
            .filter(|service| rule.service(service).is_some() && !changed.contains(service))
            .collect();
    }
    let Some((repository, branch)) = branch(rule) else {
        return Vec::new();
    };
    let sources = sources(saved);
    let changed = changed(rule, namespace, target, &sources, &[]);
    let tracking = (saved.services.iter())
        .filter(|service| crate::git::tracks(service, repository, &branch))
        .map(|service| service.config.private_dns.clone())
        .collect();
    with_image_runners(&sources, tracking)
        .into_iter()
        .filter(|service| rule.service(service).is_some() && !changed.contains(service))
        .collect()
}

pub(crate) fn pin_covered_images(pinned: &[PinnedService], intent: &mut SavedEnvironmentIntent) {
    for service in &mut intent.services {
        let ServiceSource::Image { image, .. } = &mut service.config.source else {
            continue;
        };
        if let Some(runs) = (pinned.iter())
            .find(|pinned| pinned.name == service.config.private_dns)
            .and_then(|pinned| pinned.runs(image))
        {
            *image = runs;
        }
    }
}

/// The first of `target`, a preview's specs lowered from `saved` in preview `namespace`,
/// that preview rule `rule` doesn't approve: one whose settings, build or build secrets
/// changed since it was signed, or one it doesn't name. Every Server would refuse it, so
/// neither a preview's deploy nor the view saying it would deploy goes ahead.
pub(crate) fn uncovered(
    rule: &AutoDeployRule,
    namespace: &Namespace,
    saved: &SavedEnvironmentIntent,
    target: &[RequestedServiceSpec],
) -> Option<ServiceName> {
    let sources = sources(saved);
    (target.iter())
        .find(|spec| !previews_approve(rule, namespace, &sources, spec))
        .map(|spec| spec.name.clone())
}

/// Whether preview rule `rule` approves `spec` in preview `namespace`, with its build
/// from `sources`: the image it pins, or the template, build policy and build secrets of a
/// Service it builds.
fn previews_approve(
    rule: &AutoDeployRule,
    namespace: &Namespace,
    sources: &[RuleSourceView],
    spec: &RequestedServiceSpec,
) -> bool {
    let Some(preview) = &rule.preview else {
        return false;
    };
    if ployz_core::PreviewNamespace::of(namespace).is_none() {
        return false;
    }
    if let Some(pinned) = (preview.pinned.iter()).find(|pinned| pinned.name == spec.name) {
        return preview_template(spec, namespace, true).ok() == Some(pinned.template);
    }
    let Some(approved) = rule.service(&spec.name) else {
        return false;
    };
    if let Some(from) = &approved.image_from {
        return preview_template(spec, namespace, false).ok() == Some(approved.template)
            && sources
                .iter()
                .any(|source| source.service == *from && source.shared_by.contains(&spec.name));
    }
    let (Some(policy), Some(source)) = (
        &approved.policy,
        sources.iter().find(|source| source.service == spec.name),
    ) else {
        return false;
    };
    let secrets = ployz_core::SealedRecord::of(spec).ok().and_then(|record| {
        record
            .map(|record| SealedDigest::of(&record))
            .transpose()
            .ok()
    });
    preview_template(spec, namespace, false).ok() == Some(approved.template)
        && secrets == Some(approved.secrets)
        && BuildPolicy::derive_preview(
            &source.root_dir,
            &source.build,
            spec,
            policy.platforms.clone(),
            policy.cache,
            namespace,
        )
        .as_ref()
            == Ok(policy)
}

/// The Services a push of `rule`'s branch would deploy that the rule doesn't approve:
/// each it covers whose template in `target`, or whose build policy from `sources`,
/// changed, and each of `ships` it doesn't cover. All of them when the Environment
/// moved to another Namespace. A registry rule builds nothing, so only its templates
/// count, and `sources` is not read.
pub(crate) fn changed(
    rule: &AutoDeployRule,
    namespace: &Namespace,
    target: &[RequestedServiceSpec],
    sources: &[RuleSourceView],
    ships: &[ServiceName],
) -> Vec<ServiceName> {
    let approves = |approved: &ployz_core::authority::RuleService| {
        let Some(spec) = target.iter().find(|spec| spec.name == approved.name) else {
            return false;
        };
        let template = template(spec, namespace).ok().as_ref() == Some(&approved.template);
        if let Some(from) = &approved.image_from {
            return template
                && sources.iter().any(|source| {
                    source.service == *from && source.shared_by.contains(&approved.name)
                });
        }
        let Some(approved_policy) = &approved.policy else {
            return template && rule.source.registry().is_some();
        };
        let Some(source) = sources
            .iter()
            .find(|source| source.service == approved.name)
        else {
            return false;
        };
        let policy = BuildPolicy::derive(
            &source.root_dir,
            &source.build,
            spec,
            approved_policy.platforms.clone(),
            approved_policy.cache,
        );
        template && policy == *approved_policy
    };
    let mut changed: Vec<ServiceName> = rule
        .services
        .iter()
        .filter(|approved| rule.namespace != *namespace || !approves(approved))
        .map(|approved| approved.name.clone())
        .collect();
    for service in ships {
        if rule.service(service).is_none() && !changed.contains(service) {
            changed.push(service.clone());
        }
    }
    changed.sort();
    changed
}

pub(crate) fn approved_by(
    rules: &[AutoDeployRule],
    namespace: &Namespace,
    saved: &SavedEnvironmentIntent,
    target: &[RequestedServiceSpec],
) -> Vec<ServiceName> {
    (rules.iter())
        .filter(|rule| !rule.ended)
        .flat_map(|rule| approved(rule, namespace, saved, target))
        .collect()
}

#[must_use]
pub fn revoked_reason(rule: &AutoDeployRule) -> String {
    let from = rule
        .source
        .github()
        .map_or_else(String::new, |github| format!(" from {}", github.branch));
    format!(
        "Automatic deploys{from} were revoked on {}. Your next deploy signs a new rule.",
        rule.issued_at.day_and_time(Timestamp::now())
    )
}

/// Why a push waits for the next deploy, which signs the rule again.
pub(crate) fn reapprove(changed: &[ServiceName]) -> String {
    let names: Vec<&str> = changed.iter().map(ServiceName::as_str).collect();
    format!(
        "{} changed. Pushes wait for your next deploy.",
        names.join(", ")
    )
}
