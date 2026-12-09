//! The automatic deploy rule a person signs once, the build claim a pinned GitHub builder
//! names in the audience of each token it asks GitHub for, and the token claims a Machine
//! checks against the rule.
//!
//! A rule names the repository by ID, the branch, the Environment, the builder workflow
//! pinned by commit and, per Service, the settings and build policy it approves. A Machine
//! verifies a GitHub token's signature itself, then checks every claim here against the
//! signed rule. Nothing here verifies a JWT or touches a key, so it builds for the browser.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use ts_rs::TS;
use uuid::Uuid;

use super::{
    canonical::{self, CanonicalError, Timestamp, drop_nulls},
    deploy::{Creation, PayloadDigest, placement_signed},
    keys::{Approver, Purpose, Signed, SignerKey, Statement},
    open::open_approval,
    proposal::{ProposalRef, StepBody, StepKind},
    refusal::{AuthorityRefusal, MismatchField, first_mismatch},
    scope::Ask,
    trusted_key::TrustedKeys,
    version::{Budget, Charged},
};
use crate::value::hex_newtype;
use crate::{
    BuildGrantId, ContainerKind, GithubToken, MachineId, Namespace, PortPublication,
    PreviewNamespace, RequestedServiceSpec, SealedRecord, SealingPublicKey, ServiceName,
};

/// What prefixes every build audience, so a token minted for a Ployz build names no other
/// relying party's audience.
pub const AUDIENCE_PREFIX: &str = "ployz-build:";

hex_newtype!(
    /// One rule across all its generations: 128 random bits the approver's client makes,
    /// so Cloud cannot pick one that collides with another rule's.
    RuleId, "rule ID", 16, ""
);
hex_newtype!(
    /// A Git commit as GitHub names it: 40 lowercase hex digits.
    CommitSha, "commit", 20, ""
);
impl CommitSha {
    /// The first 12 hex digits, for a line a person reads.
    #[must_use]
    pub fn short(&self) -> String {
        let mut text = self.to_string();
        text.truncate(12);
        text
    }
}

hex_newtype!(
    /// SHA-256 of a [`BuildPolicy`] in canonical JSON.
    PolicyDigest, "policy digest", 32, ""
);
hex_newtype!(
    /// SHA-256 of a build's [`SealedRecord`] in canonical JSON: ciphertexts only.
    SealedDigest, "sealed digest", 32, ""
);
hex_newtype!(
    /// The content digest of a built image, `sha256:<64 hex>`.
    BuiltImageDigest, "image digest", 32, "sha256:"
);
impl BuiltImageDigest {
    /// The content `image` names, as [`ImageRef::content`](crate::ImageRef::content) reads it.
    #[must_use]
    pub fn named_by(image: &str) -> Option<Self> {
        crate::ImageRef::new(image)
            .content()
            .and_then(|digest| Self::parse(digest.as_str()).ok())
    }
}
hex_newtype!(
    /// The X25519 key a builder makes for one build, which its build secrets are sealed to.
    RecipientKey, "recipient key", 32, ""
);
hex_newtype!(
    /// The X25519 key every Machine of a Cluster derives from its Sealing Key, which seals
    /// build secrets to a builder and which the builder writes into its image token.
    AttestKey, "attest key", 32, ""
);

impl PolicyDigest {
    /// # Errors
    /// Returns a [`CanonicalError`] when the policy has no canonical form.
    pub fn of(policy: &BuildPolicy) -> Result<Self, CanonicalError> {
        Ok(Self(
            Sha256::digest(canonical::to_canonical(policy)?).into(),
        ))
    }
}

impl SealedDigest {
    /// The digest of `record` as Cloud relays it. A field serde writes as `null` is left
    /// out, as absent.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the record has no canonical form.
    pub fn of(record: &SealedRecord) -> Result<Self, CanonicalError> {
        let mut value = serde_json::to_value(record)
            .map_err(|error| CanonicalError::Parse(error.to_string()))?;
        drop_nulls(&mut value);
        Ok(Self(
            Sha256::digest(canonical::to_canonical(&value)?).into(),
        ))
    }
}

/// A workflow event a rule builds on, as GitHub writes it in `event_name`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuleEvent {
    Push,
    WorkflowDispatch,
}

impl RuleEvent {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Push => "push",
            Self::WorkflowDispatch => "workflow_dispatch",
        }
    }
}

/// Where the builder's job runs, as GitHub writes it in `runner_environment`. Only
/// GitHub's own runners isolate one job from the next.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub enum Runner {
    #[serde(rename = "github-hosted")]
    GithubHosted,
}

impl Runner {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GithubHosted => "github-hosted",
        }
    }
}

/// The reusable workflow that builds, pinned by commit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "RuleBuilder")]
pub struct Builder {
    /// `job_workflow_ref` as GitHub writes it:
    /// `<owner>/<repository>/<path>@<ref>`.
    pub r#ref: String,
    pub sha: CommitSha,
}

/// The commit of `getployz/build` whose reusable workflow a rule approved from the CLI
/// pins by default. It must be in `getployz/build`'s own history: GitHub won't start a
/// run that calls a commit only a fork holds. Cloud's rule template pins the same.
pub const BUILDER_SHA: &str = "338f9275bb08e04068951e81ee81b2a82c383d5c";

/// The `getployz/build` commits whose workflow installs a `ployz` that no Ployz release built,
/// a lab build without the checks a rule build relies on. A Server refuses a build they ran,
/// even under a rule a person signed for one.
const RETIRED_BUILDERS: [&str; 6] = [
    "eb8e7b1daab07ba132454b385029b2ba033d3d31",
    "86765b8df6f8e87640a557d70fededbb19d2ec7d",
    "a19b4fca3adea371c25ec29f181e8c7d21037d1e",
    "a703b95af1af871dd299f300649601f047e329ad",
    "bd0e279a2753a04d3964fcb498e8c11b6f8c1e3e",
    "609eb221a49af9cefaf86bc083f57c4afaae4b7c",
];

impl Builder {
    /// Whether this is a commit Ployz retired, whose builds no Server runs.
    #[must_use]
    pub fn retired(&self) -> bool {
        RETIRED_BUILDERS.contains(&self.sha.to_string().as_str())
    }

    /// `getployz/build`'s reusable workflow at [`BUILDER_SHA`].
    #[must_use]
    pub fn pinned() -> Self {
        Self {
            r#ref: format!("getployz/build/.github/workflows/build.yml@{BUILDER_SHA}"),
            sha: CommitSha::parse(BUILDER_SHA).expect("the pinned builder is a commit"),
        }
    }
}

/// What a rule deploys: every push to one GitHub branch, built by the pinned builder, or
/// every image pushed to one registry repository. Untagged, so a GitHub rule kept before a
/// registry one could exist keeps its bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum RuleSource {
    Github(GithubSource),
    Registry(RegistrySource),
}

impl RuleSource {
    #[must_use]
    pub fn github(&self) -> Option<&GithubSource> {
        match self {
            Self::Github(github) => Some(github),
            Self::Registry(_) => None,
        }
    }

    #[must_use]
    pub fn registry(&self) -> Option<&RegistrySource> {
        match self {
            Self::Registry(registry) => Some(registry),
            Self::Github(_) => None,
        }
    }
}

/// The registry repository a rule deploys every image of, as
/// [`registry_image`](crate::registry_image) names it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RegistrySource {
    /// Lowercase, with its port when it names one; `docker.io` for Docker Hub.
    pub host: String,
    /// The path on `host`, such as `acme/web`, with `library/` for a Docker Hub official
    /// image.
    pub repository: String,
}

impl RegistrySource {
    /// `host/repository`, as a person reads it.
    #[must_use]
    pub fn name(&self) -> String {
        format!("{}/{}", self.host, self.repository)
    }
}

/// The repository, branch and workflow a GitHub rule builds from.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct GithubSource {
    /// GitHub's repository ID, which a rename or transfer keeps.
    pub repository_id: u64,
    /// GitHub's ID of the repository's owner.
    pub owner_id: u64,
    /// `owner/name`, which `workflow_ref` names and a person reads.
    pub repository: String,
    pub branch: String,
    /// The caller workflow's path in the repository, such as
    /// `.github/workflows/ployz-build.yml`.
    pub workflow: String,
    /// Sorted and distinct.
    #[serde(deserialize_with = "canonical::sorted_distinct")]
    pub events: Vec<RuleEvent>,
    pub builder: Builder,
    pub runner: Runner,
}

/// How a build describes its image, with the settings that method reads.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PolicyMethod {
    Dockerfile {
        /// Relative to the context.
        path: String,
    },
    Railpack {
        /// Railpack's build command, or `None` for the one it detects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        command: Option<String>,
    },
}

/// Which cache a rule build may use. A registry cache is not one of them: Cloud can write
/// it through Registry Credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PolicyCache {
    Off,
    /// The GitHub Actions cache, scoped by the policy's digest.
    Actions,
}

/// Every input the builder passes to `ployz build` other than the source tree. Repository
/// files may change the code, the Dockerfile included, but not this: the builder reports
/// the digest of the policy it used, and the Machine compares it with the rule's.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BuildPolicy {
    pub method: PolicyMethod,
    /// The build context, relative to the repository root.
    pub context: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target: Option<String>,
    /// Plain build args.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<String, String>>")]
    pub args: BTreeMap<String, String>,
    /// The names of the build secrets, whose sealed values the rule's `secrets` digest
    /// binds.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[ts(optional, as = "Option<BTreeSet<String>>")]
    pub secrets: BTreeSet<String>,
    /// Such as `linux/amd64`.
    pub platforms: BTreeSet<String>,
    pub cache: PolicyCache,
}

impl BuildPolicy {
    /// The policy a Service built from `root_dir` with `settings` builds with: its
    /// method, context, and its plain and Sealed variables as build args and secrets.
    /// `platforms` and `cache` come from the rule, not from the Service.
    #[must_use]
    pub fn derive(
        root_dir: &str,
        settings: &crate::config::ServiceBuildConfig,
        service: &RequestedServiceSpec,
        platforms: BTreeSet<String>,
        cache: PolicyCache,
    ) -> Self {
        let method = match settings.build_method {
            crate::config::BuildMethod::Dockerfile => PolicyMethod::Dockerfile {
                path: settings
                    .dockerfile_path
                    .clone()
                    .unwrap_or_else(|| crate::config::DEFAULT_DOCKERFILE_PATH.to_owned()),
            },
            crate::config::BuildMethod::Railpack => PolicyMethod::Railpack {
                command: settings.command.clone(),
            },
        };
        let mut args = BTreeMap::new();
        let mut secrets = BTreeSet::new();
        for (name, value) in &service.container.environment {
            match value.text() {
                Some(text) => {
                    args.insert(name.clone(), text.to_owned());
                }
                None => {
                    secrets.insert(name.clone());
                }
            }
        }
        Self {
            method,
            context: root_dir.to_owned(),
            target: None,
            args,
            secrets,
            platforms,
            cache,
        }
    }

    /// Like [`Self::derive`], for a preview rule in `namespace`: replaces `namespace`
    /// with [`PREVIEW_NAMESPACE`] in plain build args so one signed policy covers every
    /// preview.
    ///
    /// # Errors
    /// Returns [`CanonicalError::Parse`] when any plain build arg already holds
    /// [`PREVIEW_NAMESPACE`], keeping the rewrite one-to-one.
    pub fn derive_preview(
        root_dir: &str,
        settings: &crate::config::ServiceBuildConfig,
        service: &RequestedServiceSpec,
        platforms: BTreeSet<String>,
        cache: PolicyCache,
        namespace: &Namespace,
    ) -> Result<Self, CanonicalError> {
        let mut policy = Self::derive(root_dir, settings, service, platforms, cache);
        for (name, value) in &policy.args {
            if name.contains(PREVIEW_NAMESPACE) || value.contains(PREVIEW_NAMESPACE) {
                return Err(CanonicalError::Parse(format!(
                    "a preview's build arg can't hold {PREVIEW_NAMESPACE}, which stands for its Namespace"
                )));
            }
        }
        let needle = namespace.as_str();
        let mut normalized = BTreeMap::new();
        for (name, value) in policy.args {
            let key = if name.contains(needle) {
                name.replace(needle, PREVIEW_NAMESPACE)
            } else {
                name
            };
            let val = if value.contains(needle) {
                value.replace(needle, PREVIEW_NAMESPACE)
            } else {
                value
            };
            normalized.insert(key, val);
        }
        policy.args = normalized;
        Ok(policy)
    }
}

/// One Service a rule deploys on every push.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RuleService {
    pub name: ServiceName,
    /// [`PayloadDigest`] of the Service's requested spec with `container.image` emptied:
    /// every setting but the image, which the image token fills.
    pub template: PayloadDigest,
    /// The policy itself, not its digest, so the builder reads what it must build with
    /// from the rule it was relayed. Every Service of a GitHub rule has one, and none of a
    /// registry rule, which builds nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub policy: Option<BuildPolicy>,
    /// The build's Sealed record, or `None` for a build with no secrets. A registry rule's
    /// Services have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub secrets: Option<SealedDigest>,
    /// Under a preview rule, the [`preview_template`] of the same spec with its Setup
    /// Command in the hook, which a preview's first deploy runs. `None` when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seeded: Option<PayloadDigest>,
    /// The Service of the rule whose build this one runs, which builds nothing itself and
    /// has no policy: a claim of that Service's build covers it. An older Server refuses
    /// it as an unknown field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image_from: Option<ServiceName>,
}

/// What makes a rule a preview rule: it deploys each pull request's preview into a preview
/// Namespace of its own, opening the values of the Parent Environment, whose Namespace is
/// the rule's. Its source builds any branch, and each Service's template is a
/// [`preview_template`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct PreviewTerms {
    /// The Parent Environment, the only one whose Sealed values a preview opens.
    #[ts(type = "string")]
    pub parent: Uuid,
    /// The GitHub user IDs whose pushes deploy, sorted and distinct; empty for anyone who
    /// can push to the repository.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "canonical::sorted_distinct"
    )]
    #[ts(optional, as = "Option<Vec<u64>>")]
    pub pushers: Vec<u64>,
    /// The Services that run an image the rule pins by digest, such as a database, rather
    /// than one a push builds. Sorted by name and distinct.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "pinned_by_name"
    )]
    #[ts(optional, as = "Option<Vec<PinnedService>>")]
    pub pinned: Vec<PinnedService>,
}

impl PreviewTerms {
    /// Whether only some GitHub users' pushes deploy, which only a GitHub token's actor
    /// shows.
    #[must_use]
    pub fn singles_out_pushers(&self) -> bool {
        !self.pushers.is_empty()
    }
}

/// A Service a preview rule runs from the image its template pins, with no build.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct PinnedService {
    pub name: ServiceName,
    /// The image each preview runs, by digest, such as `postgres:18@sha256:…` for a
    /// Parent that names the tag `postgres:18`.
    pub image: String,
    /// The [`preview_template`] of its spec with `image`, a content digest.
    pub template: PayloadDigest,
}

impl PinnedService {
    /// The image a Service saved as `image` runs in a preview: this pin, when `image` is
    /// it or the tag it pins, else none.
    #[must_use]
    pub fn runs(&self, image: &str) -> Option<String> {
        if super::deploy::content_addressed(image) {
            return (image == self.image).then(|| image.to_owned());
        }
        super::deploy::pins_tag(image, &self.image).then(|| self.image.clone())
    }
}

/// A person's standing approval of every push to one branch: built by one pinned builder,
/// deployed with the settings it names, into one Environment on the Machines it names.
/// Signed by a Device, answered by a passkey's own prompt, signed by a browser's session,
/// or a Source step of a bundle any of them signed. A session's rule stands after the
/// session only once a Member saw it signed while the session was live.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AutoDeployRule {
    /// The Cluster's Sealing public key, which every Machine holds and Cloud cannot mint.
    pub cluster: SealingPublicKey,
    pub rule: RuleId,
    /// Each approval of the rule adds one. A Machine refuses one lower than it has seen.
    pub generation: u64,
    pub namespace: Namespace,
    /// Sorted and distinct.
    #[serde(deserialize_with = "canonical::sorted_distinct")]
    pub machines: Vec<MachineId>,
    pub source: RuleSource,
    /// Sorted by name and distinct.
    #[serde(deserialize_with = "services_by_name")]
    pub services: Vec<RuleService>,
    pub issued_at: Timestamp,
    /// True for the generation that switches the rule off.
    pub ended: bool,
    pub signer: SignerKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub proposal: Option<ProposalRef>,
    /// Present for a preview rule, which an older Server refuses as an unknown field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preview: Option<PreviewTerms>,
}

impl Statement for AutoDeployRule {
    const PURPOSE: Purpose = Purpose::Rule;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

impl StepBody for AutoDeployRule {
    fn kind(&self) -> StepKind {
        StepKind::Source
    }
    fn place(&self) -> Option<ProposalRef> {
        self.proposal
    }
    fn signer(&self) -> SignerKey {
        self.signer
    }
    fn cluster(&self) -> SealingPublicKey {
        self.cluster
    }
    fn namespace(&self) -> Option<&Namespace> {
        Some(&self.namespace)
    }
    fn ask(&self) -> Ask<'_> {
        Ask::Rule
    }
}

impl AutoDeployRule {
    /// What the rule approves for `name`, or `None` when it names no such Service.
    #[must_use]
    pub fn service(&self, name: &ServiceName) -> Option<&RuleService> {
        self.services.iter().find(|service| service.name == *name)
    }

    /// The Service whose build `name` runs: the one it runs the image of, or itself.
    #[must_use]
    pub fn built_by<'a>(&'a self, name: &'a ServiceName) -> &'a ServiceName {
        (self.service(name))
            .and_then(|service| service.image_from.as_ref())
            .unwrap_or(name)
    }

    /// The policy a build of `name` runs under, which its claim's digest binds: the one the
    /// rule approves, with the Actions cache off under a preview rule. GitHub lets any
    /// branch read the default branch's cache, so a preview's unreviewed code would read
    /// what honest builds wrote, and write what they read. A builder told the rule is no
    /// preview's digests the cache it would turn on, which the Machine refuses. A picked
    /// commit builds with it off too, so no head build reads what it wrote.
    #[must_use]
    pub fn build_policy(
        &self,
        name: &ServiceName,
        authority: &CommitAuthority,
    ) -> Option<BuildPolicy> {
        let mut policy = self.service(name)?.policy.clone()?;
        if self.preview.is_some() || matches!(authority, CommitAuthority::Selected(_)) {
            policy.cache = PolicyCache::Off;
        }
        Some(policy)
    }

    /// Check a verified GitHub token's claims against this rule, in the order the body
    /// runs them. The audience is the caller's: it depends on the holder, recipient or
    /// image in hand. A build of a commit a person approved runs on Cloud's dispatch, so the
    /// rule's pushers don't bound it.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Mismatch`] naming the first claim that does not match.
    pub fn verify_claims(
        &self,
        claims: &GithubClaims,
        authority: &CommitAuthority,
    ) -> Result<(), AuthorityRefusal> {
        let github = self.github()?;
        let Some(preview) = &self.preview else {
            return github.verify_claims(claims, &format!("refs/heads/{}", github.branch));
        };
        first_mismatch([(
            MismatchField::ClaimRef,
            !self.head_branch(claims).is_empty(),
        )])?;
        github.verify_claims(claims, &claims.git_ref)?;
        first_mismatch([(
            MismatchField::ClaimActor,
            matches!(authority, CommitAuthority::Approved(_))
                || preview.pushers.is_empty()
                || preview.pushers.contains(&claims.actor_id),
        )])
    }

    /// The branch whose head a build under this rule must be: the rule's own, or under a
    /// preview rule the branch the token was minted on. Empty for a registry rule.
    #[must_use]
    pub fn head_branch<'a>(&'a self, claims: &'a GithubClaims) -> &'a str {
        match (&self.preview, &self.source) {
            (Some(_), _) => claims
                .git_ref
                .strip_prefix("refs/heads/")
                .unwrap_or_default(),
            (None, RuleSource::Github(github)) => &github.branch,
            (None, RuleSource::Registry(_)) => "",
        }
    }

    /// Whether a Container in `namespace` deploys under this rule: the rule's own
    /// Namespace, or under a preview rule a preview Namespace carrying this rule's ID and
    /// never the Parent's.
    #[must_use]
    pub fn deploys_in(&self, namespace: &Namespace) -> bool {
        match self.preview {
            None => &self.namespace == namespace,
            Some(_) => {
                PreviewNamespace::of(namespace).is_some()
                    && namespace.as_str().get(3..19) == self.rule.to_string().get(..16)
                    && &self.namespace != namespace
            }
        }
    }

    /// The GitHub branch this rule builds.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Mismatch`] naming the source for a registry rule, which
    /// builds nothing.
    pub fn github(&self) -> Result<&GithubSource, AuthorityRefusal> {
        self.source.github().ok_or(AuthorityRefusal::Mismatch {
            field: MismatchField::RuleSource,
        })
    }

    /// Refuse a rule whose Services don't fit its source: a GitHub rule builds each with a
    /// policy, and a registry rule builds none, so its Services carry neither a policy nor
    /// build secrets, and its repository must be one [`registry_image`](crate::registry_image)
    /// names.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Mismatch`] naming the policy, or the repository.
    pub fn well_formed(&self) -> Result<(), AuthorityRefusal> {
        if self.preview.is_some() && self.source.github().is_none() {
            return Err(AuthorityRefusal::Mismatch {
                field: MismatchField::RuleSource,
            });
        }
        let fits = match &self.source {
            RuleSource::Github(_) => {
                self.services
                    .iter()
                    .all(|service| match &service.image_from {
                        None => service.policy.is_some(),
                        Some(from) => {
                            service.policy.is_none()
                                && service.secrets.is_none()
                                && self.service(from).is_some_and(|built| {
                                    built.policy.is_some() && built.image_from.is_none()
                                })
                        }
                    })
            }
            RuleSource::Registry(registry) => {
                let named = crate::registry_image(&registry.name());
                if !named.is_ok_and(|named| {
                    named.host == registry.host && named.repository == registry.repository
                }) {
                    return Err(AuthorityRefusal::Mismatch {
                        field: MismatchField::Repository,
                    });
                }
                self.services.iter().all(|service| {
                    service.policy.is_none()
                        && service.secrets.is_none()
                        && service.image_from.is_none()
                })
            }
        };
        first_mismatch([(MismatchField::Policy, fits)])
    }
}

impl GithubSource {
    /// Check `claims` came from this repository's workflow at `git_ref`, run by the pinned
    /// builder on a GitHub-hosted runner for an event this source builds on.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Mismatch`] naming the first claim that does not match.
    pub fn verify_claims(
        &self,
        claims: &GithubClaims,
        git_ref: &str,
    ) -> Result<(), AuthorityRefusal> {
        if self.builder.retired() {
            return Err(AuthorityRefusal::RetiredBuilder {
                sha: self.builder.sha.to_string(),
            });
        }
        first_mismatch([
            (
                MismatchField::ClaimRepositoryId,
                claims.repository_id == self.repository_id,
            ),
            (
                MismatchField::ClaimRepositoryOwnerId,
                claims.repository_owner_id == self.owner_id,
            ),
            (MismatchField::ClaimRefType, claims.ref_type == "branch"),
            (MismatchField::ClaimRef, claims.git_ref == git_ref),
            (
                MismatchField::ClaimEventName,
                self.events
                    .iter()
                    .any(|event| event.as_str() == claims.event_name),
            ),
            (
                MismatchField::ClaimWorkflowRef,
                claims.workflow_ref == format!("{}/{}@{git_ref}", self.repository, self.workflow),
            ),
            (
                MismatchField::ClaimJobWorkflowSha,
                claims.job_workflow_sha == self.builder.sha,
            ),
            (
                MismatchField::ClaimJobWorkflowRef,
                claims.job_workflow_ref == self.builder.r#ref,
            ),
            (
                MismatchField::ClaimRunnerEnvironment,
                claims.runner_environment == self.runner.as_str(),
            ),
        ])
    }
}

impl AutoDeployRule {
    /// What a Machine's record keeps of this rule.
    #[must_use]
    pub fn identity(&self) -> RuleIdentity<'_> {
        let (repository_id, branch, registry) = match &self.source {
            RuleSource::Github(github) => (github.repository_id, github.branch.as_str(), None),
            RuleSource::Registry(registry) => (0, "", Some(registry.name())),
        };
        RuleIdentity {
            rule: self.rule,
            generation: self.generation,
            ended: self.ended,
            repository_id,
            branch,
            registry,
            namespace: &self.namespace,
        }
    }
}

/// What a Machine records of a rule the first time it sees it, which no later generation
/// may change, and the generation in hand.
#[derive(Clone, Debug)]
pub struct RuleIdentity<'a> {
    pub rule: RuleId,
    pub generation: u64,
    pub ended: bool,
    /// GitHub's repository ID, or 0 for a registry rule.
    pub repository_id: u64,
    /// The GitHub branch, or empty for a registry rule.
    pub branch: &'a str,
    /// A registry rule's `host/repository`, so no generation moves a rule between sources.
    pub registry: Option<String>,
    pub namespace: &'a Namespace,
}

/// Open a rule for this Machine's Cluster `cluster`: signed by a Device it trusts,
/// answered by a trusted passkey's own prompt, or a Source step of a bundle either signed.
/// It names this Cluster before anything records a mark of it. It takes the rule as
/// [`Budget::charge`] answered it, so its checks are paid for before any runs.
///
/// # Errors
/// Returns the refusal of [`open_approval`], and [`AuthorityRefusal::Mismatch`] naming
/// the Cluster for a rule of another.
pub fn verify_signature(
    rule: Charged<'_, AutoDeployRule>,
    cluster: Option<SealingPublicKey>,
) -> Result<(AutoDeployRule, Approver), AuthorityRefusal> {
    let (body, by, cluster) = open_approval(rule.signed(), rule.trusted(), cluster)?;
    first_mismatch([(MismatchField::Cluster, body.cluster == cluster)])?;
    body.well_formed()?;
    Ok((body, by))
}

/// Which authority a build claims for its commit. Written into every claim, so the
/// pinned builder's audience keeps its bytes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CommitAuthority {
    /// The commit is the branch head the Machine reads from GitHub itself.
    Head,
    /// A person approved the commit for one preview of a preview rule, such as a fork's,
    /// which no branch of the repository need hold.
    Approved(Signed<CommitApproval>),
    /// A person picked the commit for named Services under one exact body of an ordinary
    /// rule. An older Server refuses it as an unknown variant.
    Selected(Signed<SelectedCommit>),
}

hex_newtype!(
    /// SHA-256 of a signed rule's exact body bytes: what a [`SelectedCommit`] and a
    /// [`VerifiedBuild`] bind, so two bodies signed at one generation stay apart.
    RuleBodyDigest, "rule body digest", 32, ""
);

impl RuleBodyDigest {
    #[must_use]
    pub fn of(rule: &Signed<AutoDeployRule>) -> Self {
        Self::of_body(&rule.body)
    }

    /// The digest of a rule body in canonical form, as a draft writes it before anyone
    /// signs it.
    #[must_use]
    pub fn of_body(body: &str) -> Self {
        Self(Sha256::digest(body.as_bytes()).into())
    }
}

/// A person's standing yes to one commit under one exact body of an ordinary rule, for
/// the Services it names: `builder_service` builds it, and each of `run_services` runs
/// it. It never widens the rule: every Service must be one the rule builds that way.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SelectedCommit {
    pub cluster: SealingPublicKey,
    /// The rule's own Namespace.
    pub namespace: Namespace,
    pub rule: RuleId,
    pub generation: u64,
    pub rule_body_sha256: RuleBodyDigest,
    pub repository_id: u64,
    pub commit: CommitSha,
    pub builder_service: ServiceName,
    /// Sorted, distinct and never empty; `image_from` consumers included.
    #[serde(deserialize_with = "nonempty_sorted_distinct")]
    pub run_services: Vec<ServiceName>,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub proposal: Option<ProposalRef>,
}

impl Statement for SelectedCommit {
    const PURPOSE: Purpose = Purpose::Commit;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

impl StepBody for SelectedCommit {
    fn kind(&self) -> StepKind {
        StepKind::Source
    }
    fn place(&self) -> Option<ProposalRef> {
        self.proposal
    }
    fn signer(&self) -> SignerKey {
        self.signer
    }
    fn cluster(&self) -> SealingPublicKey {
        self.cluster
    }
    fn namespace(&self) -> Option<&Namespace> {
        Some(&self.namespace)
    }
    fn ask(&self) -> Ask<'_> {
        Ask::Selected
    }
}

/// Which side of a selected build a Machine checks: the grant that opens the producer's
/// build secrets, or a creation of one Service that runs its image.
#[derive(Clone, Copy, Debug)]
pub enum SelectedRole<'a> {
    Producer,
    Runner(&'a ServiceName),
}

/// What a Machine checks a [`SelectedCommit`] against: the exact rule body it holds, the
/// commit and producer the build claims, and which side of the build this is.
#[derive(Clone, Copy, Debug)]
pub struct SelectedFacts<'a> {
    pub cluster: SealingPublicKey,
    pub rule_body: RuleBodyDigest,
    pub commit: CommitSha,
    pub producer: &'a ServiceName,
    pub role: SelectedRole<'a>,
}

/// One commit a person approves for one preview of a preview rule: what a pull request
/// from a fork, or from a pusher the rule doesn't name, builds under. It admits only its
/// own commit, so each new push waits for its own approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CommitApproval {
    pub cluster: SealingPublicKey,
    pub rule: RuleId,
    pub generation: u64,
    pub repository_id: u64,
    pub commit: CommitSha,
    /// The preview's own Namespace, never the Parent's.
    pub namespace: Namespace,
    pub issued_at: Timestamp,
    pub signer: SignerKey,
}

impl Statement for CommitApproval {
    const PURPOSE: Purpose = Purpose::Commit;
    const TAKES_ASSERTION: bool = true;
    fn signed_at(&self) -> Option<Timestamp> {
        Some(self.issued_at)
    }
}

impl StepBody for CommitApproval {
    fn kind(&self) -> StepKind {
        StepKind::Source
    }
    fn place(&self) -> Option<ProposalRef> {
        None
    }
    fn signer(&self) -> SignerKey {
        self.signer
    }
    fn cluster(&self) -> SealingPublicKey {
        self.cluster
    }
    fn namespace(&self) -> Option<&Namespace> {
        Some(&self.namespace)
    }
    fn ask(&self) -> Ask<'_> {
        Ask::Commit
    }
}

/// A [`CommitAuthority`] whose approval, if it carries one, an admission's [`Budget`]
/// already paid for. Only [`CommitAuthority::charge`] makes one.
#[derive(Debug)]
pub enum ChargedAuthority<'a> {
    Head,
    Approved(Charged<'a, CommitApproval>),
    Selected(Charged<'a, SelectedCommit>),
}

impl CommitAuthority {
    #[must_use]
    pub fn session_witness(&self) -> Option<super::SessionWitness> {
        match self {
            Self::Head => None,
            Self::Approved(approval) => super::SessionWitness::of(approval),
            Self::Selected(selected) => super::SessionWitness::of(selected),
        }
    }

    /// Charge to `budget` every check the approval this authority carries can cost, before
    /// anything of the admission is verified.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Overspent`] for an approval costing more than is left.
    pub fn charge<'a>(
        &'a self,
        budget: &mut Budget,
        trusted: &'a TrustedKeys,
    ) -> Result<ChargedAuthority<'a>, AuthorityRefusal> {
        Ok(match self {
            Self::Head => ChargedAuthority::Head,
            Self::Approved(approval) => {
                ChargedAuthority::Approved(budget.charge(approval, trusted)?)
            }
            Self::Selected(selected) => {
                ChargedAuthority::Selected(budget.charge(selected, trusted)?)
            }
        })
    }
}

impl AutoDeployRule {
    /// Check `authority` for a build of `commit` under this rule, in `namespace` when the
    /// caller knows it. The head needs nothing here: its caller reads it from GitHub. An
    /// approval must be one a trusted person signed for this Cluster, this preview rule's
    /// generation and repository, `commit`, and a preview Namespace of this rule.
    ///
    /// # Errors
    /// Returns the refusal of [`open_approval`], and [`AuthorityRefusal::Mismatch`] naming
    /// the first fact the approval doesn't match.
    pub fn verify_authority(
        &self,
        authority: ChargedAuthority<'_>,
        cluster: SealingPublicKey,
        commit: CommitSha,
        namespace: Option<&Namespace>,
    ) -> Result<(), AuthorityRefusal> {
        let approval = match authority {
            ChargedAuthority::Head => return Ok(()),
            ChargedAuthority::Approved(approval) => approval,
            ChargedAuthority::Selected(_) => {
                return Err(AuthorityRefusal::Mismatch {
                    field: MismatchField::SelectedCommit,
                });
            }
        };
        let (approval, _, cluster) =
            open_approval(approval.signed(), approval.trusted(), Some(cluster))?;
        first_mismatch([
            (MismatchField::Cluster, approval.cluster == cluster),
            (
                MismatchField::CommitApproval,
                self.preview.is_some()
                    && approval.rule == self.rule
                    && approval.generation == self.generation
                    && self
                        .source
                        .github()
                        .is_some_and(|github| github.repository_id == approval.repository_id)
                    && approval.commit == commit
                    && self.deploys_in(&approval.namespace)
                    && namespace.is_none_or(|namespace| *namespace == approval.namespace),
            ),
        ])
    }

    /// Check a picked commit for a build of `facts.producer` under this ordinary rule,
    /// whose exact body hashes to `facts.rule_body`. A trusted person, never a CI or agent
    /// key, must have signed it for this Cluster, this rule's Namespace, generation, body
    /// and repository, and `facts.commit`. The producer must be the Service it builds,
    /// one the rule builds with its own policy, and each Service it runs must be one that
    /// producer's build covers. A runner must be one it names. Returns the statement and
    /// its approver, whose issue time the caller checks against the Service's floor.
    ///
    /// # Errors
    /// Returns the refusal of [`open_approval`], and [`AuthorityRefusal::Mismatch`] naming
    /// the Cluster or the picked commit for any other fact it doesn't match.
    pub fn verify_selected(
        &self,
        selected: &Charged<'_, SelectedCommit>,
        facts: &SelectedFacts<'_>,
    ) -> Result<(SelectedCommit, Approver), AuthorityRefusal> {
        let (selected, by, cluster) =
            open_approval(selected.signed(), selected.trusted(), Some(facts.cluster))?;
        let role = match facts.role {
            SelectedRole::Producer => true,
            SelectedRole::Runner(service) => selected.run_services.contains(service),
        };
        first_mismatch([
            (MismatchField::Cluster, selected.cluster == cluster),
            (
                MismatchField::SelectedCommit,
                self.preview.is_none()
                    && selected.namespace == self.namespace
                    && selected.rule == self.rule
                    && selected.generation == self.generation
                    && selected.rule_body_sha256 == facts.rule_body
                    && self
                        .source
                        .github()
                        .is_some_and(|github| github.repository_id == selected.repository_id)
                    && selected.commit == facts.commit
                    && selected.builder_service == *facts.producer
                    && self.builds_for(&selected.builder_service, &selected.run_services)
                    && role,
            ),
        ])?;
        Ok((selected, by))
    }

    /// Whether `producer` is a Service this rule builds with its own policy, and each of
    /// `run` one this rule runs that producer's build for.
    #[must_use]
    pub fn builds_for(&self, producer: &ServiceName, run: &[ServiceName]) -> bool {
        self.service(producer)
            .is_some_and(|built| built.policy.is_some() && built.image_from.is_none())
            && run
                .iter()
                .all(|name| self.service(name).is_some() && self.built_by(name) == producer)
    }
}

/// Which token of a build this is: the one that asks for the build secrets, or the one
/// that reports the image.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildStage {
    /// Mint a Build Grant for `holder`, and seal the build secrets to `recipient`.
    Grant {
        holder: BuildGrantId,
        recipient: RecipientKey,
    },
    /// `image` was built, with its secrets sealed from `attest`.
    Built {
        image: BuiltImageDigest,
        attest: AttestKey,
    },
}

/// What a pinned builder attests through a token's audience. Nothing in it is secret: a
/// Machine recomputes it from facts it holds and compares the audience.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BuildClaim {
    pub cluster: SealingPublicKey,
    pub rule: RuleId,
    pub generation: u64,
    pub service: ServiceName,
    pub policy: PolicyDigest,
    /// The commit the builder checked out.
    pub commit: CommitSha,
    pub authority: CommitAuthority,
    pub stage: BuildStage,
}

impl BuildClaim {
    /// `ployz-build:` and the lowercase hex SHA-256 of the claim in canonical JSON.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the claim has no canonical form, such as a
    /// generation above 2^53 - 1.
    pub fn audience(&self) -> Result<String, CanonicalError> {
        let mut audience = AUDIENCE_PREFIX.to_owned();
        for byte in Sha256::digest(canonical::to_canonical(self)?) {
            write!(audience, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Ok(audience)
    }
}

/// The digest a rule approves for `spec` in `namespace`: its [`PayloadDigest`] with the
/// image left out. The image token fills the image, so a Saved spec and the spec a Machine
/// receives share one template.
///
/// # Errors
/// Returns a [`CanonicalError`] when the spec has no [`PayloadDigest`] in `namespace`.
pub fn template(
    spec: &RequestedServiceSpec,
    namespace: &Namespace,
) -> Result<PayloadDigest, CanonicalError> {
    let mut spec = spec.clone();
    spec.container.image = String::new();
    PayloadDigest::of(&spec, namespace)
}

/// What a creation under a rule carries in place of a signed version: the signed rule,
/// the evidence that its build is authentic, and the claim that evidence names. Cloud
/// relays all of it; a Machine trusts the claim only once the evidence checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RuleProof {
    pub rule: Signed<AutoDeployRule>,
    pub evidence: RuleEvidence,
    /// The build the evidence names; `None` exactly for [`RuleEvidence::Registry`],
    /// whose proof is the signed rule alone, and for a [`RuleEvidence::Pinned`] Service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub claim: Option<BuildClaim>,
    /// A token that may read the repository's branch head, such as an installation
    /// token narrowed to `contents: read`. `None` reads a public repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reader: Option<GithubToken>,
}

/// A rule's proof for a copy of one Service, and the sealed login its Server pulls the
/// image with under a registry rule. One value, so a Deploy, a drain or a Move hands on
/// the rule only with its login. Its fields read as `rule` and `registry_login` beside
/// what carries it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct KeptRule {
    #[serde(rename = "rule")]
    #[ts(rename = "rule")]
    pub proof: Box<RuleProof>,
    #[serde(
        rename = "registry_login",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(rename = "registry_login", optional)]
    pub login: Option<crate::SealedLogin>,
}

impl KeptRule {
    /// A built image's proof: its Server takes the image from the build, with no login.
    #[must_use]
    pub fn built(proof: RuleProof) -> Self {
        Self {
            proof: Box::new(proof),
            login: None,
        }
    }
}

/// Why a Machine may take a rule's claim as a build the rule covers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuleEvidence {
    /// The pinned builder's raw GitHub Actions OIDC token, whose audience is the claim's.
    /// The Machine also reads the branch head, which must still be the claim's commit.
    Online(GithubToken),
    /// A verified build: what a Machine of this Cluster answered once that online check
    /// passed. It stands for any commit, the head or not, while the rule's signer is
    /// trusted and its generation is the newest a Machine has seen.
    Verified(VerifiedBuild),
    /// No build: the Service is one a preview rule pins, whose template names its image.
    Pinned,
    /// A registry rule's: the Machine asks the registry itself for the digest the
    /// Container names, with the Service's sealed login, and runs what that pull placed.
    Registry,
}

impl RuleProof {
    /// The build claim GitHub evidence names, refusing a proof whose claim doesn't fit
    /// its evidence.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Malformed`] for GitHub evidence with no claim, or
    /// registry evidence with one.
    pub fn build_claim(&self) -> Result<Option<&BuildClaim>, AuthorityRefusal> {
        match (&self.evidence, &self.claim) {
            (RuleEvidence::Online(_) | RuleEvidence::Verified(_), Some(claim)) => Ok(Some(claim)),
            (RuleEvidence::Registry | RuleEvidence::Pinned, None) => Ok(None),
            (RuleEvidence::Online(_) | RuleEvidence::Verified(_), None) => {
                Err(AuthorityRefusal::Malformed {
                    purpose: Purpose::Rule,
                    problem: "its GitHub evidence names no build".to_owned(),
                })
            }
            (RuleEvidence::Registry | RuleEvidence::Pinned, Some(_)) => {
                Err(AuthorityRefusal::Malformed {
                    purpose: Purpose::Rule,
                    problem: "its registry or pinned evidence names a build".to_owned(),
                })
            }
        }
    }
}

hex_newtype!(
    /// HMAC-SHA256, under a key every Machine of the Cluster derives from its Sealing Key
    /// and nothing else can, over [`VerifiedBuild::input`]. Only a Machine whose online
    /// check of a rule's build passed makes one.
    VerifiedBuild, "verified build", 32, "", "64 lowercase hex digits"
);

impl VerifiedBuild {
    /// The bytes a verified build is a MAC of: a fixed prefix, the SHA-256 of the signed
    /// rule's body in hex, a newline, and the claim in canonical JSON. So one build of one
    /// commit of one Service, under one approval of one rule in one Cluster.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the claim has no canonical form.
    pub fn input(
        rule: &Signed<AutoDeployRule>,
        claim: &BuildClaim,
    ) -> Result<Vec<u8>, CanonicalError> {
        let mut input = crate::separation::VERIFIED_BUILD.to_vec();
        input.extend(RuleBodyDigest::of(rule).to_string().as_bytes());
        input.push(b'\n');
        input.extend(canonical::to_canonical(claim)?.as_bytes());
        Ok(input)
    }
}

/// What a Machine knows when it checks a rule against a deploy request: its own facts and,
/// for a build checked online, the branch head it read from GitHub just now.
#[derive(Clone, Copy, Debug)]
pub struct RuleFacts<'a> {
    /// The Sealing public key this Machine holds.
    pub cluster: SealingPublicKey,
    /// The attest key this Machine derives from it.
    pub attest: AttestKey,
    pub machine: &'a MachineId,
    /// The Namespace of the Container the request creates or acts on.
    pub namespace: &'a Namespace,
    /// The Service the request creates or acts on.
    pub service: &'a ServiceName,
    /// The branch head, read online; `None` for a verified build, which needs none.
    pub head: Option<CommitSha>,
}

impl AutoDeployRule {
    /// Check a new Container under this rule: the rule's Cluster, Environment and Service,
    /// a live generation, a builder Ployz still trusts, `claim` naming this rule's build of
    /// the head when `facts` read one, an image built with secrets sealed from this
    /// Machine's attest key, a spec that runs exactly that image, and that the spec with
    /// its image left out is the template the rule approves. A spec whose placement is
    /// signed, because it reads data a Server keeps or reaches the host, also needs this
    /// Machine among the rule's. `claim` must already be authentic: a GitHub token names
    /// its audience, or a verified build holds for it. Returns the image.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::RetiredBuilder`] for a retired builder, and
    /// [`AuthorityRefusal::Mismatch`] naming the first other fact that does not hold.
    pub fn verify_creation(
        &self,
        claim: &BuildClaim,
        facts: &RuleFacts<'_>,
        creation: Creation<'_>,
    ) -> Result<BuiltImageDigest, AuthorityRefusal> {
        let mismatch = |field| AuthorityRefusal::Mismatch { field };
        if creation.service != facts.service || &creation.spec.name != facts.service {
            return Err(mismatch(MismatchField::Service));
        }
        let github = self.github()?;
        if github.builder.retired() {
            return Err(AuthorityRefusal::RetiredBuilder {
                sha: github.builder.sha.to_string(),
            });
        }
        let built = self.built_by(facts.service);
        let policy = self
            .build_policy(built, &claim.authority)
            .map(|policy| PolicyDigest::of(&policy));
        self.admits_here(facts, &creation)?;
        first_mismatch([
            (MismatchField::Cluster, claim.cluster == facts.cluster),
            (
                MismatchField::Service,
                policy.is_some() && claim.service == *built,
            ),
            (MismatchField::Rule, claim.rule == self.rule),
            (
                MismatchField::Generation,
                claim.generation == self.generation,
            ),
            (
                MismatchField::Policy,
                policy.is_some_and(|policy| policy.ok() == Some(claim.policy)),
            ),
            (
                MismatchField::Commit,
                facts.head.is_none_or(|head| claim.commit == head),
            ),
        ])?;
        let (image, attest) = match claim.stage {
            BuildStage::Built { image, attest } => (image, attest),
            BuildStage::Grant { .. } => return Err(mismatch(MismatchField::Stage)),
        };
        if attest != facts.attest {
            return Err(mismatch(MismatchField::AttestKey));
        }
        if BuiltImageDigest::named_by(&creation.spec.container.image) != Some(image) {
            return Err(mismatch(MismatchField::Image));
        }
        self.approves_spec(facts, &creation)?;
        Ok(image)
    }

    /// Check a new Container under this registry rule: the facts every rule checks, as
    /// [`Self::verify_creation`] does, and a spec that names an image of the rule's
    /// repository by digest, as [`registry_image`](crate::registry_image) reads it, with
    /// every other setting the rule approves. Returns the repository and digest the Machine
    /// must pull from the registry itself before it runs anything.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Mismatch`] naming the first fact that does not hold.
    pub fn verify_registry_creation(
        &self,
        facts: &RuleFacts<'_>,
        creation: Creation<'_>,
    ) -> Result<RegistryPin, AuthorityRefusal> {
        let mismatch = |field| AuthorityRefusal::Mismatch { field };
        if creation.service != facts.service || &creation.spec.name != facts.service {
            return Err(mismatch(MismatchField::Service));
        }
        let source = self
            .source
            .registry()
            .filter(|_| self.preview.is_none())
            .ok_or(mismatch(MismatchField::RuleSource))?;
        self.admits_here(facts, &creation)?;
        let named = crate::registry_image(&creation.spec.container.image)
            .map_err(|_| mismatch(MismatchField::Image))?;
        if named.host != source.host || named.repository != source.repository {
            return Err(mismatch(MismatchField::Repository));
        }
        let digest = named.digest.ok_or(mismatch(MismatchField::Image))?;
        self.approves_spec(facts, &creation)?;
        Ok(RegistryPin {
            source: source.clone(),
            digest,
        })
    }

    /// What every rule checks of a creation before its source: its Cluster, this Machine
    /// for a spec whose placement is signed, its Environment, a live generation and a
    /// Service the rule names.
    fn admits_here(
        &self,
        facts: &RuleFacts<'_>,
        creation: &Creation<'_>,
    ) -> Result<(), AuthorityRefusal> {
        let requested = creation.spec.to_requested();
        first_mismatch([
            (MismatchField::Cluster, self.cluster == facts.cluster),
            (
                MismatchField::Machine,
                !placement_signed(&requested) || self.machines.contains(facts.machine),
            ),
            (MismatchField::Environment, self.deploys_in(facts.namespace)),
            (MismatchField::EndedRule, !self.ended),
            (
                MismatchField::Service,
                self.service(facts.service).is_some(),
            ),
        ])
    }

    /// What every rule checks of a creation after its image: a hook its spec declares,
    /// Volumes born in its Environment, and the template the rule approves.
    fn approves_spec(
        &self,
        facts: &RuleFacts<'_>,
        creation: &Creation<'_>,
    ) -> Result<(), AuthorityRefusal> {
        let mismatch = |field| AuthorityRefusal::Mismatch { field };
        if creation.kind == ContainerKind::PreDeployHook && creation.spec.pre_deploy.is_none() {
            return Err(mismatch(MismatchField::Hook));
        }
        if !creation.spec.volume_graph().born_in(facts.namespace) {
            return Err(mismatch(MismatchField::VolumesEnvironment));
        }
        let service = self
            .service(facts.service)
            .ok_or_else(|| mismatch(MismatchField::Service))?;
        let requested = creation.spec.to_requested();
        let approved = match &self.preview {
            None => template(&requested, facts.namespace).is_ok_and(|t| t == service.template),
            Some(preview) => {
                self.verify_preview(preview, facts.namespace, creation)?;
                preview_template(&requested, facts.namespace, false)
                    .is_ok_and(|t| t == service.template || Some(t) == service.seeded)
            }
        };
        if !approved {
            return Err(mismatch(MismatchField::Payload));
        }
        Ok(())
    }
}

/// The image a registry rule's creation runs, as its spec names it: the approved
/// repository, and the digest this Machine must pull from that registry itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryPin {
    pub source: RegistrySource,
    pub digest: crate::ImageDigest,
}

impl RegistryPin {
    /// `host/repository@sha256:…`, the reference the Machine pulls.
    #[must_use]
    pub fn reference(&self) -> String {
        format!("{}@{}", self.source.name(), self.digest)
    }
}

impl AutoDeployRule {
    /// Check a new Container of a Service this preview rule pins, which needs no build:
    /// the rule's Cluster, a preview Namespace of the rule, a live generation, no hook, an
    /// image named by its content, and the spec the rule approves, image included.
    ///
    /// # Errors
    /// Returns [`AuthorityRefusal::Mismatch`] naming the first fact that does not hold.
    pub fn verify_pinned(
        &self,
        facts: &RuleFacts<'_>,
        creation: Creation<'_>,
    ) -> Result<(), AuthorityRefusal> {
        let mismatch = |field| AuthorityRefusal::Mismatch { field };
        let pinned = self.preview.as_ref().and_then(|preview| {
            let pinned = preview
                .pinned
                .iter()
                .find(|pinned| &pinned.name == facts.service)?;
            Some((preview, pinned))
        });
        let Some((preview, pinned)) = pinned
            .filter(|_| creation.service == facts.service && &creation.spec.name == facts.service)
        else {
            return Err(mismatch(MismatchField::Service));
        };
        let requested = creation.spec.to_requested();
        first_mismatch([
            (MismatchField::Cluster, self.cluster == facts.cluster),
            (
                MismatchField::Machine,
                !placement_signed(&requested) || self.machines.contains(facts.machine),
            ),
            (MismatchField::Environment, self.deploys_in(facts.namespace)),
            (MismatchField::EndedRule, !self.ended),
            (
                MismatchField::Hook,
                creation.kind != ContainerKind::PreDeployHook,
            ),
            (
                MismatchField::Image,
                super::deploy::content_addressed(&requested.container.image),
            ),
            (
                MismatchField::VolumesEnvironment,
                creation.spec.volume_graph().born_in(facts.namespace),
            ),
        ])?;
        self.verify_preview(preview, facts.namespace, &creation)?;
        if preview_template(&requested, facts.namespace, true).ok() != Some(pinned.template) {
            return Err(mismatch(MismatchField::Payload));
        }
        Ok(())
    }

    /// What a preview's spec holds beyond its template: Volumes born for this preview
    /// alone, only the Parent's Sealed values, and Ingress hostnames that each name the
    /// preview, so no two previews share one.
    fn verify_preview(
        &self,
        preview: &PreviewTerms,
        namespace: &Namespace,
        creation: &Creation<'_>,
    ) -> Result<(), AuthorityRefusal> {
        let spec = creation.spec;
        first_mismatch([
            (
                MismatchField::VolumesEnvironment,
                spec.volume_graph()
                    .volumes()
                    .iter()
                    .filter_map(|volume| volume.source.birth())
                    .all(|birth| &birth.namespace == namespace && birth.is_preview()),
            ),
            (
                MismatchField::SealedValues,
                spec.container
                    .sealed_identity
                    .as_ref()
                    .is_none_or(|identity| identity.environment == preview.parent),
            ),
            (
                MismatchField::Hostname,
                spec.ports.iter().all(|port| match port {
                    PortPublication::Ingress { hostname, .. } => {
                        hostname.as_str().contains(namespace.as_str())
                    }
                    PortPublication::Host { .. } => true,
                }),
            ),
        ])
    }
}

/// What a preview rule writes in place of a preview's Namespace.
pub const PREVIEW_NAMESPACE: &str = "{preview-namespace}";

/// The digest a preview rule approves for `spec`, a preview's spec in its preview
/// Namespace `namespace`: [`template`]'s, with the image kept only for a Service the rule
/// pins, each Volume's birth left out, and `namespace` replaced by [`PREVIEW_NAMESPACE`]
/// wherever it appears. So one approval covers every preview, each with its own Volumes.
///
/// A spec that already holds [`PREVIEW_NAMESPACE`] has no template: it would digest as one
/// holding `namespace` there, and a key it renames could overwrite one it holds. Refusing
/// it keeps the rewrite one-to-one, since the placeholder can't overlap itself.
///
/// # Errors
/// Returns a [`CanonicalError`] when the spec has no [`PayloadDigest`] in `namespace`, or
/// holds [`PREVIEW_NAMESPACE`].
pub fn preview_template(
    spec: &RequestedServiceSpec,
    namespace: &Namespace,
    keep_image: bool,
) -> Result<PayloadDigest, CanonicalError> {
    let mut spec = spec.clone();
    if !keep_image {
        spec.container.image = String::new();
    }
    spec.mount_graph = spec
        .mount_graph
        .scope_to_namespace(namespace)
        .map_err(|error| CanonicalError::Parse(error.to_string()))?;
    let placeholder_bytes = PREVIEW_NAMESPACE.as_bytes();
    let namespace_bytes = namespace.as_str().as_bytes();
    for config in spec.mount_graph.configs_mut() {
        if contains_bytes(&config.content, placeholder_bytes) {
            return Err(CanonicalError::Parse(format!(
                "a preview's spec can't hold {PREVIEW_NAMESPACE}, which stands for its Namespace"
            )));
        }
        if contains_bytes(&config.content, namespace_bytes) {
            config.content = replace_bytes(&config.content, namespace_bytes, placeholder_bytes);
        }
    }
    let mut holds_placeholder = false;
    let digest = PayloadDigest::of_scoped(&spec, |value| {
        holds_placeholder = value.to_string().contains(PREVIEW_NAMESPACE);
        if let Some(Value::Array(volumes)) = value.get_mut("volumes") {
            for volume in volumes {
                if let Some(Value::Object(source)) = volume.get_mut("source") {
                    source.remove("birth");
                }
            }
        }
        placeholder(value, namespace.as_str());
    })?;
    if holds_placeholder {
        return Err(CanonicalError::Parse(format!(
            "a preview's spec can't hold {PREVIEW_NAMESPACE}, which stands for its Namespace"
        )));
    }
    Ok(digest)
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn replace_bytes(mut haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    while !haystack.is_empty() {
        if let Some(rest) = haystack.strip_prefix(needle) {
            out.extend_from_slice(replacement);
            haystack = rest;
        } else if let Some((first, rest)) = haystack.split_first() {
            out.push(*first);
            haystack = rest;
        }
    }
    out
}

fn placeholder(value: &mut Value, namespace: &str) {
    match value {
        Value::String(text) => {
            if text.contains(namespace) {
                *text = text.replace(namespace, PREVIEW_NAMESPACE);
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| placeholder(item, namespace)),
        Value::Object(fields) => {
            let renamed: Vec<String> = fields
                .keys()
                .filter(|key| key.contains(namespace))
                .cloned()
                .collect();
            for key in renamed {
                if let Some(field) = fields.remove(&key) {
                    fields.insert(key.replace(namespace, PREVIEW_NAMESPACE), field);
                }
            }
            fields
                .values_mut()
                .for_each(|field| placeholder(field, namespace));
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// The claims of a GitHub Actions OIDC token that a rule checks, parsed after its signature
/// verified. GitHub writes IDs as decimal strings; they are numbers here. Claims a rule
/// does not read, such as `sub`, are ignored.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
pub struct GithubClaims {
    pub iss: String,
    pub aud: String,
    pub jti: String,
    #[serde(deserialize_with = "seconds")]
    pub iat: Timestamp,
    #[serde(deserialize_with = "seconds")]
    pub exp: Timestamp,
    #[serde(deserialize_with = "seconds")]
    pub nbf: Timestamp,
    #[serde(deserialize_with = "decimal")]
    pub repository_id: u64,
    #[serde(deserialize_with = "decimal")]
    pub repository_owner_id: u64,
    pub repository: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub ref_type: String,
    pub sha: CommitSha,
    pub event_name: String,
    pub workflow_ref: String,
    pub job_workflow_ref: String,
    pub job_workflow_sha: CommitSha,
    pub runner_environment: String,
    #[serde(deserialize_with = "decimal")]
    pub run_id: u64,
    #[serde(deserialize_with = "decimal")]
    pub run_attempt: u64,
    #[serde(deserialize_with = "decimal")]
    pub actor_id: u64,
}

fn seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
    let seconds = u64::deserialize(deserializer)?;
    seconds
        .checked_mul(1000)
        .and_then(|millis| Timestamp::from_millis(millis).ok())
        .ok_or_else(|| serde::de::Error::custom("a token time is out of range"))
}

fn decimal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let text = String::deserialize(deserializer)?;
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(serde::de::Error::custom("a GitHub ID is a decimal string"));
    }
    text.parse()
        .map_err(|_| serde::de::Error::custom("a GitHub ID is out of range"))
}

fn pinned_by_name<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<PinnedService>, D::Error> {
    canonical::sorted_by(deserializer, |service: &PinnedService| &service.name)
}

fn nonempty_sorted_distinct<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ServiceName>, D::Error> {
    let names: Vec<ServiceName> = canonical::sorted_distinct(deserializer)?;
    if names.is_empty() {
        return Err(serde::de::Error::custom(
            "a picked commit runs some Service",
        ));
    }
    Ok(names)
}

fn services_by_name<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<RuleService>, D::Error> {
    canonical::sorted_by(deserializer, |service: &RuleService| &service.name)
}

#[cfg(test)]
#[path = "rule_tests.rs"]
mod tests;
