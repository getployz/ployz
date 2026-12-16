//! The versions a person's passkey signs in one prompt: one step of one bundle per
//! Service, drafted where the person signs, from specs and tag pins Cloud relays.

use crate::RuleId;
use crate::canonical::StepDigest;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    Against, Approved, ApprovedChange, AutoDeployRule, Before, BirthError, Births, ChangeSummary,
    Held, HeldContainer, Mounts, PlannedVolumes, RuleBasis, RuleDraft, RuleDraftError, RuleTerms,
    ServiceVersion, SignerKey, TrustedGrant, TrustedKeys, TrustedPasskey, Unknown, birth,
    canonical::{CanonicalError, Timestamp, to_canonical},
    deploy::{content_addressed, placement_signed},
    keys::Signed,
    proposal::{ProposalApproval, ProposalRef, ProposalStep, StepKind},
    rule::{Builder, CommitSha, RegistrySource, RuleBodyDigest, RuleSource, SelectedCommit},
    rule_draft::{RuleImageView, RuleSourceView, SourceSummary},
    source::{ReviewedSource, SignedSource, SourceError},
};
use crate::{
    DeviceKey, MachineId, Namespace, OperationId, RequestedServiceSpec, SealingPublicKey,
    ServiceName,
};

/// What a person is asked to sign: the specs of `services` in `namespace`, each tag image
/// pinned by `pins`, under `operation`, open from `issued_at` to `expires_at`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionsAsked {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    /// The plan's Volumes, which the draft mints births for.
    #[serde(default)]
    pub volumes: PlannedVolumes,
    /// Fallback for a fresh exclusive Volume outside a rule's own births.
    #[serde(default)]
    pub first_on: Option<MachineId>,
    pub services: Vec<RequestedServiceSpec>,
    /// The image each tag runs as, by the whole tag reference. Cloud looks them up.
    #[serde(default)]
    pub pins: BTreeMap<String, String>,
    pub operation: OperationId,
    pub issued_at: Timestamp,
    pub expires_at: Timestamp,
    /// The signer's own random bytes, which the births' nonces come from.
    pub seed: [u8; 16],
    /// What each mount is compared with.
    pub against: Relayed,
    /// What a Source step drafts the Environment's automatic deploy rule from, when the
    /// signer's tap may sign one.
    #[serde(default)]
    pub source: Option<SourceAsked>,
    /// Where each Git Service of `services` builds from, with the commit the review shows.
    /// One the Source step's rule covers builds under it; any other is signed as a source.
    #[serde(default)]
    pub commits: Vec<CommitAsked>,
    /// The commits a person picks, one per producer, each signed under the rule the
    /// Source step drafts, or else the live rule `source` keeps.
    #[serde(default)]
    pub selected: Vec<SelectedAsked>,
    #[serde(default = "passkey_signer")]
    pub signer: SignerKey,
}

const fn passkey_signer() -> SignerKey {
    SignerKey::Passkey(super::OwnPrompt::Passkey)
}

/// A Git Service's source as the Store relays it, and its branch's latest commit as Cloud
/// last saw it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitAsked {
    pub source: RuleSourceView,
    pub commit: CommitSha,
}

/// One commit a person picks for a producer and the Services that run its build.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedAsked {
    pub commit: CommitSha,
    pub builder_service: ServiceName,
    pub run_services: BTreeSet<ServiceName>,
}

/// What a Source step drafts its rule from, as the Store relays it for the revision the
/// tap goes with: the rules the Environment keeps, ended or not, where each Service builds
/// from, the settings a push deploys, and every Server of the Cluster.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceAsked {
    #[serde(default)]
    pub rules: Vec<Signed<AutoDeployRule>>,
    pub sources: Vec<RuleSourceView>,
    /// The Saved Services that run a registry's image.
    #[serde(default)]
    pub images: Vec<RuleImageView>,
    /// Lowered as a push deploys them, each built image left a placeholder.
    pub target: Vec<RequestedServiceSpec>,
    pub machines: Vec<MachineId>,
    /// The repository owner's GitHub ID.
    pub owner_id: u64,
    /// When absent, the kept rule's builder, or Ployz's own release for a new rule or when
    /// the person turns the rule on.
    #[serde(default)]
    pub builder: Option<Builder>,
    /// The branch or registry repository the person approves automatic deploys for:
    /// Automatic deploys' Approve again, a Deploy that builds what only a new rule
    /// covers, as [`reopens`] names it, or Auto-deploy turned on for an image. It always
    /// signs that rule's next generation, and a rule they ended starts again.
    #[serde(default)]
    pub on: Option<SourceOn>,
}

/// What a person turns automatic deploys on for.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum SourceOn {
    Branch(PushBranch),
    Images(PushImages),
}

/// A branch a rule follows: the repository's GitHub ID and the branch's name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushBranch {
    pub repository_id: u64,
    pub branch: String,
}

/// A registry repository whose every pushed image a rule deploys.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushImages {
    pub registry: RegistrySource,
}

impl SourceAsked {
    fn rule(
        self,
        (cluster, namespace, volumes): (SealingPublicKey, &Namespace, &PlannedVolumes),
        (issued_at, seed, signer): (Timestamp, &[u8; 16], SignerKey),
    ) -> Result<Option<(AutoDeployRule, RuleBasis)>, RuleDraftError> {
        let mut basis = RuleBasis {
            namespace: namespace.clone(),
            rules: self.rules,
            sources: self.sources,
            images: self.images,
            target: self.target,
            volumes: volumes.clone(),
            minted: Births::new(),
        };
        let (asked, on, machines, owner_id) = (self.builder, self.on, self.machines, self.owner_id);
        let terms = |kept: Option<&AutoDeployRule>| RuleTerms {
            cluster,
            machines: machines.clone(),
            owner_id,
            builder: (asked.clone())
                .or_else(|| match on {
                    Some(_) => None,
                    None => kept
                        .and_then(|kept| kept.source.github())
                        .map(|kept| kept.builder.clone()),
                })
                .unwrap_or_else(Builder::pinned),
            platform: super::rule_draft::renewed_platform(kept),
            // The births the Version steps mint come from the same seed, so a Volume both
            // mount is born once.
            new_rule: RuleId::from_bytes(*seed),
            issued_at,
            signer,
        };
        Ok(source_rule(&mut basis, &terms, on.as_ref())?.map(|rule| (rule, basis)))
    }
}

/// What a rule drafted for its source is drafted with: the Cluster, Servers, builder and
/// platform for the rule `basis` keeps for that source, if any.
pub type TermsFor<'a> = &'a dyn Fn(Option<&AutoDeployRule>) -> RuleTerms;

/// The rule a tap signs as its Source step for what `basis` reads, with `terms` for the
/// rule it renews, or none when each live rule still approves every Service of its branch
/// on every Server it may place one on. With `on` the person asked for that branch's or
/// repository's rule, so it is signed even when the kept one approves, and one they ended
/// starts again; without it, a Save or Deploy renews only a live rule of a branch, or
/// signs the first rule of an Environment whose Services build from one branch, and renews
/// a live rule of a registry. `terms` names a new rule when none is kept for its source,
/// and seeds the births it mints.
///
/// # Errors
/// Whatever [`AutoDeployRule::draft`] refuses.
pub fn source_rule(
    basis: &mut RuleBasis,
    terms: TermsFor<'_>,
    on: Option<&SourceOn>,
) -> Result<Option<AutoDeployRule>, RuleDraftError> {
    for covered in candidates(basis, on) {
        let kept = covered.kept(basis);
        let mut drafting = basis.clone();
        let rule = covered.draft(&mut drafting, terms(kept.as_ref()))?;
        let approved =
            on.is_none() && kept.is_some_and(|kept| approves(&kept, &rule, &drafting.target));
        if !approved {
            *basis = drafting;
            return Ok(Some(rule));
        }
    }
    Ok(None)
}

/// The Services a Source step covers, and the source they deploy from.
enum Covered {
    Branch(u64, String, Vec<ServiceName>),
    Images(RegistrySource, Vec<ServiceName>),
}

impl Covered {
    fn kept(&self, basis: &RuleBasis) -> Option<AutoDeployRule> {
        match self {
            Self::Branch(repository_id, branch, _) => basis.kept_branch(*repository_id, branch),
            Self::Images(source, _) => basis.kept_registry(source),
        }
    }

    fn draft(
        &self,
        basis: &mut RuleBasis,
        terms: RuleTerms,
    ) -> Result<AutoDeployRule, RuleDraftError> {
        match self {
            Self::Branch(_, _, names) => AutoDeployRule::draft(basis, names, terms),
            Self::Images(source, names) => {
                AutoDeployRule::draft_images(basis, source, names, terms)
            }
        }
    }
}

/// What a Save needs to keep pushes deploying, read from the Store's rule view alone,
/// before any Server or passkey is reached.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SourceNeed {
    /// No Source step: each rule was ended, or each live one approves what a push of its
    /// branch deploys wherever it may place it.
    None,
    /// The kept rules approve the settings, and only the Servers one names may be out of
    /// date: a placed Service may land on a Server it doesn't name.
    Servers,
    /// A new rule, or a generation for settings a kept rule doesn't approve.
    Rule,
}

/// What a Save of what `basis` reads needs for its Source step, as
/// [`VersionsAsked::draft`] decides it, from the view alone. Every Server a kept rule
/// names stands in for the Cluster's, which only a Server reports.
#[must_use]
pub fn source_need(basis: &RuleBasis) -> SourceNeed {
    let mut need = SourceNeed::None;
    for covered in candidates(basis, None) {
        let Some(kept) = covered.kept(basis) else {
            return SourceNeed::Rule;
        };
        let github = kept.source.github();
        let terms = RuleTerms {
            cluster: kept.cluster,
            machines: kept.machines.clone(),
            owner_id: github.map_or(0, |github| github.owner_id),
            builder: github.map_or_else(Builder::pinned, |github| github.builder.clone()),
            platform: super::rule_draft::renewed_platform(Some(&kept)),
            new_rule: kept.rule,
            issued_at: kept.issued_at,
            signer: SignerKey::Passkey(super::OwnPrompt::Passkey),
        };
        let mut basis = basis.clone();
        need = need.max(match covered.draft(&mut basis, terms) {
            Ok(next) if approves(&kept, &next, &basis.target) => {
                match placed(&next, &basis.target) {
                    true => SourceNeed::Servers,
                    false => SourceNeed::None,
                }
            }
            _ => SourceNeed::Rule,
        });
    }
    need
}

fn candidates(basis: &RuleBasis, on: Option<&SourceOn>) -> Vec<Covered> {
    let covered = match on {
        Some(SourceOn::Images(on)) => {
            vec![Covered::Images(
                on.registry.clone(),
                basis.image_services(&on.registry),
            )]
        }
        Some(SourceOn::Branch(on)) => vec![Covered::Branch(
            on.repository_id,
            on.branch.clone(),
            basis.on_branch(on.repository_id, &on.branch),
        )],
        None => {
            let branches = basis.branches();
            let live: Vec<Covered> = (branches.iter())
                .filter(|(repository_id, branch)| {
                    (basis.kept_branch(*repository_id, branch)).is_some_and(|kept| !kept.ended)
                })
                .map(|(repository_id, branch)| {
                    let names = basis.on_branch(*repository_id, branch);
                    Covered::Branch(*repository_id, branch.clone(), names)
                })
                .collect();
            let unruled = (basis.kept().iter()).all(|kept| kept.source.github().is_none());
            let one =
                branches.len() == 1 && (basis.sources.iter()).all(|source| source.branch.is_some());
            let registries = (basis.kept().into_iter())
                .filter(|kept| !kept.ended)
                .filter_map(|kept| kept.source.registry().cloned())
                .map(|source| {
                    let names = basis.image_services(&source);
                    Covered::Images(source, names)
                });
            let github: Vec<Covered> = match (live.is_empty(), unruled && one) {
                (true, true) => (branches.into_iter())
                    .map(|(repository_id, branch)| {
                        let names = basis.on_branch(repository_id, &branch);
                        Covered::Branch(repository_id, branch, names)
                    })
                    .collect(),
                _ => live,
            };
            github.into_iter().chain(registries).collect()
        }
    };
    (covered.into_iter())
        .filter(|covered| match covered {
            Covered::Branch(_, _, names) | Covered::Images(_, names) => !names.is_empty(),
        })
        .collect()
}

/// The branch a Deploy that builds `building` signs a rule for, when only a new rule
/// builds them: none is kept for it, or the person ended it. The first such branch one of
/// them builds from. None while each of their branches has a live rule: a Save or Deploy
/// signs its next generation without naming a branch.
#[must_use]
pub fn reopens(basis: &RuleBasis, building: &[ServiceName]) -> Option<PushBranch> {
    (basis.sources.iter())
        .filter(|source| building.contains(&source.service))
        .filter_map(|source| {
            Some(PushBranch {
                repository_id: source.repository_id,
                branch: source.branch.clone()?,
            })
        })
        .find(|branch| {
            (basis.kept_branch(branch.repository_id, &branch.branch)).is_none_or(|kept| kept.ended)
        })
}

/// Whether `kept` approves what `next` would: on, with the same rule, branch, builder and
/// Services, and every Server `next` names unless no Service it covers is placed by its spec.
fn approves(kept: &AutoDeployRule, next: &AutoDeployRule, target: &[RequestedServiceSpec]) -> bool {
    let same_source = match (&kept.source, &next.source) {
        (RuleSource::Github(kept), RuleSource::Github(next)) => {
            kept.repository_id == next.repository_id
                && kept.branch == next.branch
                && kept.builder == next.builder
        }
        (RuleSource::Registry(kept), RuleSource::Registry(next)) => kept == next,
        (RuleSource::Github(_), RuleSource::Registry(_))
        | (RuleSource::Registry(_), RuleSource::Github(_)) => false,
    };
    !kept.ended
        && kept.rule == next.rule
        && kept.namespace == next.namespace
        && same_source
        && kept.services == next.services
        && (next
            .machines
            .iter()
            .all(|machine| kept.machines.contains(machine))
            || !placed(next, target))
}

/// Whether a spec places a Service `rule` covers, so the Servers it names matter.
fn placed(rule: &AutoDeployRule, target: &[RequestedServiceSpec]) -> bool {
    (rule.services.iter())
        .filter_map(|service| target.iter().find(|spec| spec.name == service.name))
        .any(placement_signed)
}

/// What Ployz Cloud relays to compare each mount with: each Service's last approved
/// version, the keys one enforcing Server trusts, and the mounts of the Containers its
/// Servers list.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relayed {
    /// By the name each spec runs under. A Service left out has no version to compare with.
    #[serde(default)]
    pub parents: BTreeMap<ServiceName, Parent>,
    pub trusted: Trust,
    /// The Members that Server takes receipts from, which a parent's admission receipt is
    /// checked against. `None` checks none, so a session-signed parent reads as unchecked.
    #[serde(default)]
    pub receipts: Option<super::ReceiptTrust>,
    pub containers: Vec<HeldContainer>,
    /// Each Server whose Containers weren't listed, by name.
    #[serde(default)]
    pub unanswered: Vec<String>,
}

/// A Service's newest parentless signed version, as the Config Store keeps it.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "parent", rename_all = "snake_case")]
pub enum Parent {
    Signed {
        statement: Signed<ServiceVersion>,
        spec: Box<RequestedServiceSpec>,
    },
    /// No Deployment ran one. `deployed` when the Service runs anyway.
    Missing { deployed: bool },
}

/// The keys one Server trusts, as its Inspect reports them.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Trust {
    #[serde(default)]
    pub devices: Vec<DeviceKey>,
    #[serde(default, deserialize_with = "super::trusted_key::readable_passkeys")]
    pub passkeys: Vec<TrustedPasskey>,
    #[serde(default, deserialize_with = "super::scope::readable_grants")]
    pub grants: Vec<TrustedGrant>,
}

impl Relayed {
    /// Each Service's version in `namespace` checked against the relayed keys for
    /// `cluster`, and the relayed Containers' mounts.
    fn evidence(
        self,
        cluster: SealingPublicKey,
        namespace: &Namespace,
    ) -> (BTreeMap<ServiceName, Before>, Held) {
        let Trust {
            devices,
            passkeys,
            grants,
        } = self.trusted;
        let trusted = TrustedKeys::new(devices, passkeys, grants);
        let before = (self.parents.into_iter())
            .map(|(service, parent)| {
                let before = match parent {
                    Parent::Missing { deployed: false } => Before::New,
                    Parent::Missing { deployed: true } => Before::Unknown(Unknown::NoRecord),
                    Parent::Signed { statement, spec } => Approved::verify(
                        &statement,
                        (*spec).clone(),
                        (&trusted, cluster),
                        (namespace, &service),
                        self.receipts.as_ref(),
                    )
                    .map_or(Before::Claimed(Unknown::Unchecked, spec), Before::Approved),
                };
                (service, before)
            })
            .collect();
        let held = Held::relayed(self.containers, self.unanswered);
        (before, held)
    }
}

/// The bundle a passkey answers, each step body a Server is handed with it, and what the
/// person reads before answering.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct VersionsDraft {
    pub bundle: String,
    pub steps: Vec<VersionStep>,
    pub lines: Vec<String>,
    /// Each Service's change in words, from the specs `lines` show.
    pub summaries: Vec<ChangeSummary>,
    /// The lines that use data the person must say yes to, each after its Service. The
    /// passkey's answer is the yes.
    pub confirm: Vec<String>,
    /// The automatic deploy rule its Source step signs, with what the person reads of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<RuleDraft>,
    /// The next generation of each other rule that gives up a Service to `source`, each a
    /// Source step after it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<RuleDraft>>")]
    pub withdrawals: Vec<RuleDraft>,
    /// The picked commits its Source steps sign, after the rule's.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<SelectedStep>>")]
    pub selected: Vec<SelectedStep>,
}

/// One picked commit's step: what it signs, and the body a Server is handed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct SelectedStep {
    pub commit: CommitSha,
    pub builder_service: ServiceName,
    pub run_services: Vec<ServiceName>,
    pub body: String,
}

/// One Service's step, with what the Store records beside it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct VersionStep {
    pub service: ServiceName,
    pub body: String,
    pub births: Births,
    /// The image the Servers run, by digest.
    pub image: String,
    /// The tag the Saved State names, when `image` is its pin.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tag: Option<String>,
    /// The source a Server builds, when `image` is its token.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<SignedSource>,
}

#[derive(Debug, thiserror::Error)]
pub enum DraftError {
    #[error("No service to sign. Nothing signed.")]
    Empty,
    #[error("{0} is listed twice. Nothing signed.")]
    Twice(ServiceName),
    #[error("{0} has no digest pinned for its image. Nothing signed.")]
    Unpinned(ServiceName),
    #[error("The digest pinned for {0} names another image. Nothing signed.")]
    OtherImage(ServiceName),
    #[error("No commit of {0}'s branch is known yet. Try again in a moment.")]
    NoCommit(ServiceName),
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error(transparent)]
    Birth(#[from] BirthError),
    #[error("A version has no canonical form. Nothing signed.")]
    Canonical(#[from] CanonicalError),
    #[error(transparent)]
    Rule(#[from] RuleDraftError),
    #[error("No live automatic deploy rule builds this commit. Nothing signed.")]
    NoRule,
    #[error("{0} doesn't build every service picked with it. Nothing signed.")]
    Unbuilt(ServiceName),
}

impl VersionsAsked {
    /// One first version of each Service, which forgets nothing, signed at `issued_at` as
    /// one step of a bundle a passkey answers, in the order the lines show them, then the
    /// automatic deploy rule's Source step when `source` asks for one. A Git Service that
    /// rule covers builds under it and gets no version; any other is signed as the source
    /// `commits` names for it. None when only a Source was asked for and the kept rule
    /// still approves it.
    ///
    /// # Errors
    /// Refuses before any bundle: no Service and no Source, one listed twice, a tag with no
    /// pin, a pin that isn't the tag itself `@sha256:` and 64 hex digits, a Git Service with
    /// no commit or a disconnected branch, a Volume from another Environment, a rule that
    /// can't be drafted, or a body with no canonical form.
    pub fn draft(self) -> Result<Option<VersionsDraft>, DraftError> {
        if self.services.is_empty() && self.source.is_none() && self.selected.is_empty() {
            return Err(DraftError::Empty);
        }
        let Self {
            mut services,
            against,
            source,
            commits,
            selected,
            ..
        } = self;
        let kept = source
            .as_ref()
            .map_or_else(Vec::new, |source| source.rules.clone());
        let namespace = &self.namespace;
        let machines = source
            .as_ref()
            .map_or_else(Vec::new, |asked| asked.machines.clone());
        let rule = match source {
            Some(asked) => asked.rule(
                (self.cluster, namespace, &self.volumes),
                (self.issued_at, &self.seed, self.signer),
            )?,
            None => None,
        };
        if let Some((rule, _)) = &rule {
            services.retain(|spec| {
                !crate::is_built_image(&spec.container.image) || rule.service(&spec.name).is_none()
            });
        }
        let mut pins = BTreeMap::new();
        let mut sources = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for spec in &services {
            if !seen.insert(&spec.name) {
                return Err(DraftError::Twice(spec.name.clone()));
            }
            let image = &spec.container.image;
            if crate::is_built_image(image) {
                let asked = (commits.iter())
                    .find(|asked| asked.source.service == spec.name)
                    .ok_or_else(|| DraftError::NoCommit(spec.name.clone()))?;
                let source = SignedSource::of(&asked.source, spec, asked.commit)?;
                let repository = asked.source.repository.clone();
                sources.insert(spec.name.clone(), ReviewedSource { repository, source });
                continue;
            }
            if content_addressed(image) {
                continue;
            }
            let pin = self
                .pins
                .get(image)
                .ok_or_else(|| DraftError::Unpinned(spec.name.clone()))?;
            if !super::deploy::pins_tag(image, pin) {
                return Err(DraftError::OtherImage(spec.name.clone()));
            }
            pins.insert(spec.name.clone(), pin.clone());
        }
        let (before, held) = against.evidence(self.cluster, namespace);
        let minted = birth::mint(
            &mut services,
            (namespace, &self.volumes, Some(&before)),
            self.issued_at,
            |name| birth::nonce(&self.seed, name),
            |spec, name| {
                if let Some(birth) = rule.as_ref().and_then(|(_, basis)| basis.minted.get(name)) {
                    return birth.first_on;
                }
                self.first_on
                    .or_else(|| super::rule_draft::first_server(spec, &machines))
            },
        )?;
        let mounts = Mounts {
            namespace,
            volumes: &self.volumes,
            minted: &minted,
            now: self.issued_at,
            against: Some(Against {
                before: &before,
                held: Some(&held),
            }),
        };
        let approved = ApprovedChange::of(&services, namespace, (&pins, &sources), &mounts)
            .map_err(|error| match error {
                super::deploy::ChangeError::Digest(error) => DraftError::Canonical(error),
                super::deploy::ChangeError::Mounts(error) => DraftError::Birth(error),
            })?;
        let signer = self.signer;
        let mut steps = Vec::new();
        let mut listed = Vec::new();
        for (index, change) in (0_u32..).zip(&approved) {
            let body = to_canonical(&ServiceVersion {
                cluster: self.cluster,
                namespace: namespace.clone(),
                service: change.service.clone(),
                digest: change.digest,
                signed_at: self.issued_at,
                signer,
                proposal: Some(ProposalRef {
                    operation: self.operation,
                    index,
                }),
                forget_older: false,
                parent: None,
                from: None,
            })?;
            listed.push(ProposalStep {
                index,
                kind: StepKind::Version,
                digest: StepDigest::of(&body),
            });
            let births = services
                .iter()
                .find(|spec| spec.name == change.service)
                .map(|spec| birth::carried(spec, &minted))
                .unwrap_or_default();
            steps.push(VersionStep {
                service: change.service.clone(),
                body,
                births,
                image: change.image.clone(),
                tag: change.tag.clone(),
                source: change
                    .source
                    .as_ref()
                    .map(|reviewed| reviewed.source.clone()),
            });
        }
        let (source, withdrawals) = match rule {
            Some((mut rule, basis)) => {
                let place = ProposalRef {
                    operation: self.operation,
                    index: u32::try_from(listed.len()).unwrap_or(u32::MAX),
                };
                rule.proposal = Some(place);
                let withdrawals = (rule.withdrawals(&basis).into_iter())
                    .zip(1..)
                    .map(|(mut withdrawal, after)| {
                        withdrawal.proposal = Some(ProposalRef {
                            operation: place.operation,
                            index: place.index.saturating_add(after),
                        });
                        Ok(RuleDraft {
                            births: Births::new(),
                            ..withdrawal.drafted(&basis)?
                        })
                    })
                    .collect::<Result<Vec<_>, CanonicalError>>()?;
                (Some(rule.drafted(&basis)?), withdrawals)
            }
            None => (None, Vec::new()),
        };
        for rule in source.iter().chain(&withdrawals) {
            listed.push(ProposalStep {
                index: u32::try_from(listed.len()).unwrap_or(u32::MAX),
                kind: StepKind::Source,
                digest: StepDigest::of(&rule.body),
            });
        }
        let selected = if selected.is_empty() {
            Vec::new()
        } else {
            let mut under: Vec<(String, AutoDeployRule)> = Vec::new();
            if let Some(rule) = &source
                && let Ok(opened) = serde_json::from_str::<AutoDeployRule>(&rule.body)
            {
                under.push((rule.body.clone(), opened));
            }
            under.extend((kept.iter()).filter_map(|kept| {
                let opened = kept.open().ok().filter(|opened| !opened.ended)?;
                Some((kept.body.to_string(), opened))
            }));
            let mut steps = Vec::new();
            for asked in selected {
                let run_services: Vec<ServiceName> = asked.run_services.into_iter().collect();
                let (signed, rule) = (under.iter())
                    .find(|(_, rule)| rule.service(&asked.builder_service).is_some())
                    .ok_or(DraftError::NoRule)?;
                let github = (rule.source.github())
                    .filter(|_| rule.preview.is_none())
                    .ok_or(DraftError::NoRule)?;
                if run_services.is_empty()
                    || !rule.builds_for(&asked.builder_service, &run_services)
                {
                    return Err(DraftError::Unbuilt(asked.builder_service));
                }
                let index = u32::try_from(listed.len()).unwrap_or(u32::MAX);
                let body = to_canonical(&SelectedCommit {
                    cluster: self.cluster,
                    namespace: rule.namespace.clone(),
                    rule: rule.rule,
                    generation: rule.generation,
                    rule_body_sha256: RuleBodyDigest::of_body(signed),
                    repository_id: github.repository_id,
                    commit: asked.commit,
                    builder_service: asked.builder_service.clone(),
                    run_services: run_services.clone(),
                    issued_at: self.issued_at,
                    signer,
                    proposal: Some(ProposalRef {
                        operation: self.operation,
                        index,
                    }),
                })?;
                listed.push(ProposalStep {
                    index,
                    kind: StepKind::Source,
                    digest: StepDigest::of(&body),
                });
                steps.push(SelectedStep {
                    commit: asked.commit,
                    builder_service: asked.builder_service,
                    run_services,
                    body,
                });
            }
            steps
        };
        if listed.is_empty() {
            return Ok(None);
        }
        let bundle = to_canonical(&ProposalApproval {
            cluster: self.cluster,
            environment: namespace.clone(),
            operation: self.operation,
            steps: listed,
            issued_at: self.issued_at,
            expires_at: self.expires_at,
            signer,
        })?;
        let mut confirm: Vec<String> = (approved.iter())
            .flat_map(|change| {
                let service = change.service.as_str();
                (change.confirm.iter()).map(move |line| format!("{service}: {line}"))
            })
            .collect();
        if let Some(rule) = &source {
            let summary = &rule.summary;
            confirm.extend((summary.services.iter()).flat_map(|service| {
                let name = service.name.as_str();
                (service.confirm.iter()).map(move |line| format!("{name}: {line}"))
            }));
            if let SourceSummary::Github {
                pinned: false,
                builder,
                ..
            } = &summary.source
            {
                confirm.push(format!("builder {builder}, not Ployz's own release"));
            }
        }
        let summaries = approved
            .iter()
            .map(|change| change.summary.clone())
            .collect();
        // Cloud chose each pin, so the person reads the whole signed reference, never a
        // short prefix of it.
        let lines = approved
            .into_iter()
            .flat_map(|change| {
                ApprovedChange {
                    tag: None,
                    ..change
                }
                .lines()
            })
            .collect::<Vec<String>>();
        let lines = lines
            .into_iter()
            .chain(selected.iter().map(|step| {
                format!(
                    "{}: commit {}",
                    step.run_services
                        .iter()
                        .map(ServiceName::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    step.commit
                )
            }))
            .collect();
        Ok(Some(VersionsDraft {
            bundle,
            steps,
            lines,
            summaries,
            confirm,
            source,
            withdrawals,
            selected,
        }))
    }
}

#[cfg(test)]
#[path = "version_draft_tests.rs"]
mod tests;
