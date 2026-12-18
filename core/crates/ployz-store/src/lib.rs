//! The Config Store: all authored configuration and its history, behind one
//! synchronous interface. `read` answers a [`Query`] and `write` applies a
//! [`Command`], each in one transaction; in-process callers pass the payload itself
//! for its typed answer. Runners, GitHub builds and automation have methods of
//! their own. Storage is its only I/O.

mod applied;
mod auto_rule;
mod automation;
mod branch;
mod build;
mod builders;
mod canvas;
pub mod catalog;
mod client_sealed;
mod command;
mod config_item;
mod deployment;
mod digest;
mod domain;
mod error;
pub mod followup;
mod git;
mod github;
mod id;
mod image_freshness;
mod names;
mod old_cli;
mod permission;
mod policy;
mod pr_environment;
mod project;
mod project_plan;
mod pull_request;
mod query;
mod region;
mod region_move;
mod registry;
mod removal;
mod replay;
mod reseal;
mod review;
mod rules;
mod scope;
mod seal_scrub;
mod sealed_values;
mod sealing;
mod sealing_targets;
mod service;
mod settings;
mod staged;
mod stand_alone;
mod storage;
mod tag_follow;
mod teardown;
mod template;
pub mod template_catalog;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod trace;
mod trusted;
mod typed_address;
mod variables;
mod volume;

use std::collections::BTreeSet;

use ployz_core::RpcError;

pub use applied::{Applied, AppliedRecorded, Owned, RecordApplied};
pub use auto_rule::{
    ApproveRule, ONLY_A_PERSON_SIGNS_RULES, RULE_APPROVE_GONE, RuleChange, RuleLine, RulePrior,
    RuleQuery, RuleState, RuleView, SavedRule, revoked_reason,
};
pub use automation::{
    Automated, BranchHead, CheckConclusion, CheckStatus, CheckSuite, Skipped, SystemEvent,
};
pub use branch::{NamedRow, RowRef, SyncChange};
pub use branch::{SyncChanges, SyncClash, SyncPick, SyncQuery, SyncRow, SyncView, Synced};
pub use build::{Behind, SourceCommit, SourceState, SourcesQuery, SourcesView};
pub use build::{
    BuildLogQuery, BuildLogView, BuildReport, BuildStatus, BuildView, COHORT_CLOSED, GitSource,
    GithubAsked, GithubBuild, GithubBuildId, GithubClaims, GithubCohort, GithubEnd, GithubGrant,
    GithubHandOff, GithubInput, GithubOwed, GithubRecorded, GithubReport, GithubRerun, GithubRule,
    GithubRun, GithubSettled, ImageToken, RunEnd, UNRESERVED, VerifiedClaim,
};
pub use builders::{BuildOrder, BuildOrderQuery, BuildOrderView, Builder, SetBuildOrder};
pub use client_sealed::SecretValue;
pub use command::*;
pub use deployment::loss::{VolumeLoss, docker_volume};
pub use deployment::pick::{IMAGE_GONE, Pick};
pub use deployment::{
    CiVerdict, Claimed, CleanupStatus, DeployedNode, DeploymentStatus, DeploymentStep,
    DeploymentSummary, DeploymentView, DeploymentWarning, FailedAt, Failure, GitPush,
    IngressAction, IngressFailure, IngressRepair, NodeLabel, NodeOutcome, NodeStatus, Outcome,
    Parent, ParentQuery, ParentView, Pinned, PostedVersion, RanService, RowPhase, RowState,
    RowTracker, RowTransition, RunEvidence, Running, RunningQuery, RunningView, ServerProgress,
    ServerRow, StepName, StoppedBy, TagPin, Unclaimed, UploadBase, UploadedSource, VersionsFields,
    VersionsQuery, VersionsView, WaitingService,
};
pub use domain::{
    AddDomain, ClusterDomain, ClusterDomainStatus, DnsLookup, Domain, DomainAction, DomainAdded,
    DomainChange, DomainEdit, DomainEvidence, DomainName, DomainQuery, DomainRow, DomainStaged,
    DomainStatus, DomainView, DomainsQuery, DomainsView, LoginShown, PublishedHostname,
    RemoveDomain, SetGeneratedDomain, TunnelEvidence,
};
pub use error::{Accept, Confirmation, did_you_mean};
pub use git::{AuthorizedRepository, CreateGitService};
pub use github::{
    GithubFileBody, GithubFileQuery, GithubFileView, GithubTreeQuery, GithubTreeView,
};
pub use id::*;
pub use image_freshness::{ImageFreshness, ImageObservation};
pub use permission::Permission;
/// A Compare row's id, as Sync names it.
pub use ployz_core::config::RowId;
pub use project_plan::{
    AppliedQuery, AppliedSummary, AppliedView, ProjectChange, ProjectChangeKind, ProjectField,
    ProjectNode, ProjectPlanQuery, ProjectPlanView,
};
pub use pull_request::{
    ClosePreview, DeployPullRequestPreview, NotDeployed, OpenPreviewsQuery, OpenPreviewsView,
    PrPlansQuery, PrPlansView, PreviewLink, PreviewOutcome, PreviewPlan, PreviewRow,
    PreviewRuleQuery, PreviewRuleView, PreviewServer, PreviewSettings, PreviewsQuery, PreviewsView,
    PullRequest, PullRequestQuery, PullRequestRef, PullRequestView, SetPrPlan, Standing, Sweep,
};
pub use query::*;
pub use region::{
    NameRegion, NewRegionQuery, NewRegionView, Region, RegionName, RegionsQuery, RegionsView,
    deserialize_key, deserialize_optional_key, region_key, region_servers,
};
pub use region_move::{Leaving, NextDeploy, RegionMove, Seat};
pub use removal::{
    CancelRemoval, ConsentedQuery, ConsentedView, DeleteNow, Due, DueQuery, Fix, Left, LeftStatus,
    Removal, RemovalCancelled, Remove, RemovedQuery, RemovedView, Residual, TrashQuery, TrashView,
    Trashed, Waiting,
};
pub use reseal::{LegacyCount, Resealed};
pub use review::history::{HistoryAction, SavedRevision};
pub use review::{
    ApprovalOperation, ApprovalRequired, ApprovalSubject, DataEffect, DestructiveEffect,
    DestructiveKind, DiffView, NodeChange, OperationVerb, ReviewVersion, Stale, introduced_source,
};
pub use rules::{BrokenReference, Missing, ReferenceAt};
pub use scope::{EnvironmentRef, EnvironmentSummary, lists_projects};
pub use sealed_values::SealedVariable;
pub use sealing::SealingKey;
pub use settings::{
    Apply, NodeName, PlainValue, SecretCell, SecretInput, SettingPath, refuse_unknown_region,
};
pub use staged::{AgentVia, Staged, StagedBy, StagingAgent};
pub use storage::Converted;
pub use tag_follow::TagObserved;
pub use teardown::{
    AppliedVolume, AskOrAllow, AskSetting, EnvironmentAsks, EnvironmentAsksView,
    EnvironmentListing, EnvironmentRemoval, EnvironmentsQuery, EnvironmentsView,
    OrganizationRemoved, ProjectsQuery, ProjectsView, RemovedBecause, SetDefaultEnvironment,
    SetEnvironmentAsks,
};
pub use template::{
    EveryPath, MissingTemplateSecret, PlannedTemplateGroup, TEMPLATE_FEATURES, TemplateBuild,
    TemplateCommandHealthcheck, TemplateConfig, TemplateConfigFile, TemplateDomain,
    TemplateDomainChoice, TemplateEnvEntry, TemplateFeature, TemplateGroup, TemplateHealthcheck,
    TemplateHttpHealthcheck, TemplateInput, TemplateInputKind, TemplateKind, TemplateLogin,
    TemplateMount, TemplatePlanQuery, TemplatePlanView, TemplatePublic, TemplateSecretKind,
    TemplateSecretSlot, TemplateService, TemplateSource, TemplateSpec, TemplateVolume, created,
    unsupported_features, validate_template_spec,
};
pub use template_catalog::{TemplateIndex, TemplateIndexEntry, TemplateVariant};
pub use trusted::{
    Approval, Asks, ObservationFailure, ObservationStage, RunningObservation, SealingRecipient,
    Signers, Trusted, VolumeObservation,
};
pub use variables::{DEFAULT_SECRET_GENERATOR, MadeSecret, SealedGenerated, holds_secret_text};
pub use volume::birth::VolumeRestored;
pub use volume::size::{Unheld, VolumeResized};

/// Who is asking, and in which Organization. Every read and write is scoped to it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Actor {
    /// The Organization whose configuration it reads and writes.
    pub organization: OrganizationId,
    /// Who acts, as Cloud authenticated them; none for the Store's own automation
    /// and the hidden local Store.
    pub principal: Option<Principal>,
}

impl Actor {
    /// The Store's own automation in `organization`: nobody in particular.
    #[must_use]
    pub const fn system(organization: OrganizationId) -> Self {
        Self {
            organization,
            principal: None,
        }
    }
}

/// One Config Store over one database.
pub struct ConfigStore {
    storage: storage::Storage,
    sealing: SealingKey,
    converted: Option<Converted>,
}

impl ConfigStore {
    /// Open the Store at `url` (`postgres://…` in Cloud; `sqlite:PATH`, or `sqlite::memory:` for tests),
    /// creating and migrating its tables as needed. Secrets are sealed with `sealing`.
    ///
    /// # Errors
    /// Returns `invalid_argument` for an unsupported URL, or a storage error.
    pub fn open(url: &str, sealing: SealingKey) -> Result<Self, RpcError> {
        let (storage, converted) = storage::Storage::open(url)?;
        Ok(Self {
            storage,
            sealing,
            converted,
        })
    }

    /// What converting Conditional Syncs to offers did, when this open converted them:
    /// the receipt its caller logs. `None` once an earlier open did.
    #[must_use]
    pub const fn converted(&self) -> Option<&Converted> {
        self.converted.as_ref()
    }

    /// Answer `query` — a [`Query`], or one of its payloads for its own view —
    /// from one consistent state.
    ///
    /// # Errors
    /// Returns an RPC error: `not_found`, `ambiguous` or `invalid_argument` for what the
    /// query names, or a storage error.
    pub fn read<Q: Ask>(&self, who: &Actor, query: &Q) -> Result<Q::View, RpcError> {
        self.read_trusted(who, query, &Trusted::default())
    }

    /// [`read`](Self::read) with what Cloud observed itself, such as the certificates
    /// behind a domain's status. Never pass caller-supplied evidence.
    ///
    /// # Errors
    /// As [`read`](Self::read).
    pub fn read_trusted<Q: Ask>(
        &self,
        who: &Actor,
        query: &Q,
        trusted: &Trusted,
    ) -> Result<Q::View, RpcError> {
        deployment::cleanup::read(&self.storage, |tx| {
            query.answer(&mut Call { tx, who, trusted })
        })
    }

    /// Apply `command` — a [`Command`], or one of its payloads for its own result —
    /// in one transaction: all of it, or none.
    ///
    /// # Errors
    /// Returns an RPC error: `invalid_argument`, `not_found`, `ambiguous` or `conflict`
    /// for what the command asks, or a storage error.
    pub fn write<C: Tell>(&self, who: &Actor, command: &C) -> Result<C::Written, RpcError> {
        self.write_trusted(who, command, &Trusted::default())
    }

    /// [`write`](Self::write) with evidence Cloud gathered itself, such as which
    /// repositories the Organization may read. Never pass caller-supplied evidence.
    ///
    /// # Errors
    /// As [`write`](Self::write).
    pub fn write_trusted<C: Tell>(
        &self,
        who: &Actor,
        command: &C,
        trusted: &Trusted,
    ) -> Result<C::Written, RpcError> {
        self.with_call(who, trusted, |call| command.apply(call))
    }

    /// Run `work` in one write transaction, with the [`Call`] of caller `who` and the
    /// evidence `trusted`: what the caller holds, and the servers it names.
    fn with_call<T>(
        &self,
        who: &Actor,
        trusted: &Trusted,
        work: impl FnOnce(&mut Call<'_>) -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let trusted = trusted.held_by(who);
        let by = trusted.staged_by(who);
        self.storage.write(|tx| {
            let tx = &mut staged::Staging { tx, by: by.clone() };
            let trusted = trusted.naming(tx, who)?;
            work(&mut Call {
                tx,
                who,
                trusted: &trusted,
            })
        })
    }

    /// [`write_trusted`](Self::write_trusted) a [`Command`], answering with the pull
    /// requests whose checks it may move, found in the same transaction.
    ///
    /// # Errors
    /// As [`write`](Self::write).
    pub fn commit(
        &self,
        who: &Actor,
        command: &Command,
        trusted: &Trusted,
    ) -> Result<Committed, RpcError> {
        self.with_call(who, trusted, |call| {
            let written = command.apply(call)?;
            let checks = match written.environment() {
                Some(environment) => pull_request::project_checks(call.tx, environment)?,
                None => Vec::new(),
            };
            Ok(Committed { written, checks })
        })
    }

    /// The pull requests whose checks a change in `environment` may move: those of
    /// the open PR Environments in its Project. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn checks(&self, environment: &EnvironmentId) -> Result<Vec<PullRequestRef>, RpcError> {
        self.storage
            .read(|tx| pull_request::project_checks(tx, environment))
    }

    /// Every name under which any Container of `environment`, present or past, may hold
    /// a Sealed value, as of now. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn sealed_names(&self, environment: &EnvironmentId) -> Result<BTreeSet<String>, RpcError> {
        self.storage
            .read(|tx| review::sealed::names(tx, environment.as_str()))
    }

    /// Organizations with a secret the Store sealed itself in some Working State or
    /// Saved head: those a reseal has work in. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn legacy_organizations(&self) -> Result<Vec<OrganizationId>, RpcError> {
        self.storage.read(reseal::legacy_organizations)
    }

    /// How many secrets the Store sealed itself `organization` holds, by whether a
    /// reseal converts them. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn legacy_count(&self, organization: &OrganizationId) -> Result<LegacyCount, RpcError> {
        self.storage
            .read(|tx| reseal::legacy_count(tx, organization))
    }

    /// Every Sealed variable in the Working State, Saved head or Applied State of
    /// `organization`'s Environments, whoever sealed it, ordered by Project, Environment,
    /// Service and key. Empty when the Organization holds no Sealed value. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn sealed_values(
        &self,
        organization: &OrganizationId,
    ) -> Result<Vec<SealedVariable>, RpcError> {
        self.storage
            .read(|tx| sealed_values::sealed_values(tx, organization))
    }

    /// The Environments of `organization` whose Working State or Saved head holds a
    /// secret the Store sealed itself. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn reseal_environments(
        &self,
        organization: &OrganizationId,
    ) -> Result<Vec<EnvironmentId>, RpcError> {
        self.storage
            .read(|tx| reseal::reseal_environments(tx, organization))
    }

    /// Seal every secret of `environment` the Store sealed itself for `recipient`,
    /// the Cluster's key, in its Working State and Saved head, in one transaction.
    /// Running it again changes nothing. In-process only.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown Environment, or a storage error.
    pub fn reseal(
        &self,
        environment: &EnvironmentId,
        recipient: &SealingRecipient,
    ) -> Result<Resealed, RpcError> {
        self.storage
            .write(|tx| reseal::reseal(tx, environment, recipient, &self.sealing))
    }

    /// Bind a queued Deployment to `runner` and return its frozen Deploy Intent, with
    /// its registry credentials opened and its secrets still sealed for the Machine.
    /// In-process only: never exposed over HTTPS. The same runner may claim again
    /// until it records a Deploy Preview; after that its claim leaves the outcome
    /// unknown.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown Deployment, `conflict` when another runner
    /// owns it, a newer one replaced it, it was cancelled or ended, this runner
    /// already prepared it, or its values can't deploy, which fails it with why; or
    /// a storage error.
    pub fn claim(&self, deployment: &DeploymentId, runner: &RunnerId) -> Result<Claimed, RpcError> {
        match self
            .storage
            .write(|tx| deployment::claim(tx, deployment, runner))?
        {
            deployment::Taken::Claimed(claimed) => Ok(*claimed),
            deployment::Taken::Refused(refusal) => Err(refusal.into_error()),
        }
    }

    /// What `organization` keeps for the spec `query` names: its newest signed versions,
    /// at most as many as one request carries, and the newest verified build of its image
    /// under the rule its Environment keeps now. What a drain sends a Server with the copy
    /// it moves there. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn versions(
        &self,
        organization: &OrganizationId,
        query: &VersionsQuery,
    ) -> Result<VersionsView, RpcError> {
        self.storage
            .read(|tx| deployment::versions::versions(tx, organization.as_str(), query))
    }

    /// The newest verified build kept for `image` of Service `service` in `namespace`,
    /// under the rule and generation its Environment keeps now: what Deployment `deployment`'s runner
    /// carries for a rule-built image it reuses, as a drain does for a copy. In-process
    /// only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn verified_proof(
        &self,
        deployment: &DeploymentId,
        service: (&ployz_core::Namespace, &ployz_core::ServiceName),
        image: ployz_core::authority::BuiltImageDigest,
    ) -> Result<Option<ployz_core::authority::RuleProof>, RpcError> {
        self.storage.read(|tx| {
            let organization = deployment::organization(tx, deployment)?;
            build::verified_proof(tx, organization.as_str(), service, image)
        })
    }

    /// Keep what the Servers issued for the images Deployment `deployment` ran, by
    /// runtime Service, for a later Deployment or drain of the same image. In-process
    /// only.
    ///
    /// # Errors
    /// Returns `conflict` when another runner holds the Deployment, or a storage error.
    pub fn keep_verified(
        &self,
        deployment: &DeploymentId,
        runner: &RunnerId,
        kept: &std::collections::BTreeMap<ployz_core::ServiceName, VerifiedClaim>,
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| build::keep_verified(tx, deployment, runner, kept))
    }

    /// Keep the build a Server answered for each Service's signed source in Deployment
    /// `deployment`, for a later creation of the same spec. A build of another source than
    /// the Service's signed one is skipped. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` when another runner holds the Deployment, or a storage error.
    pub fn keep_source_built(
        &self,
        deployment: &DeploymentId,
        runner: &RunnerId,
        built: &std::collections::BTreeMap<
            ployz_core::ServiceName,
            ployz_core::authority::SourceBuilt,
        >,
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| deployment::versions::keep_source_built(tx, deployment, runner, built))
    }

    /// Keep the admission receipt each of `admitted` carries beside the signed version
    /// Deployment `deployment` already holds for its Service, so a later run or Deployment
    /// of it carries the receipt once the Server that issued it is gone. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` when another runner holds the Deployment, or a storage error.
    pub fn keep_admitted(
        &self,
        deployment: &DeploymentId,
        runner: &RunnerId,
        admitted: &[ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>],
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| deployment::versions::keep_admitted(tx, deployment, runner, admitted))
    }

    /// Record when steps of Deployment `deployment` ran, replacing what an earlier write
    /// said of the same step. Cloud writes the steps before a runner claims it, and the
    /// runner the rest. In-process only.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown Deployment, or a storage error.
    pub fn record_steps(
        &self,
        deployment: &DeploymentId,
        steps: &[DeploymentStep],
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| deployment::steps::record(tx, deployment, steps))
    }

    /// Record what `runner` did with the Deployment it claimed; confirmed Node Outcomes
    /// advance Applied State. Recording the same evidence twice changes nothing.
    /// In-process only: never exposed over HTTPS.
    ///
    /// # Errors
    /// Returns `conflict` when another runner owns the Deployment or it already
    /// recorded different evidence, `invalid_argument` for evidence that does not
    /// match it, or a storage error.
    pub fn record(
        &self,
        deployment: &DeploymentId,
        runner: &RunnerId,
        evidence: RunEvidence,
    ) -> Result<DeploymentSummary, RpcError> {
        self.record_with_live_at(deployment, runner, evidence, None)
            .map(|(summary, _)| summary)
    }

    /// Record evidence and a pending switch. Also return the last saved runner or
    /// cleanup lease deadline in Unix seconds.
    ///
    /// # Errors
    /// Returns the same errors as [Self::record].
    pub fn record_with_live_at(
        &self,
        deployment: &DeploymentId,
        runner: &RunnerId,
        evidence: RunEvidence,
        pending_live_at: Option<i64>,
    ) -> Result<(DeploymentSummary, Option<i64>), RpcError> {
        self.storage
            .write(|tx| deployment::record(tx, deployment, runner, evidence, pending_live_at))
    }

    /// Whether the Store stopped this runner's cleanup after the traffic switch.
    /// # Errors
    /// Returns a storage error, or not found for a missing Deployment.
    pub fn cleanup_unconfirmed(&self, deployment: &DeploymentId) -> Result<bool, RpcError> {
        self.storage.read(|tx| {
            Ok(deployment::load(tx, deployment)?.summary.cleanup
                == Some(CleanupStatus::Unconfirmed))
        })
    }

    /// Every queued Deployment no runner claimed, admitted before `before` (Unix
    /// seconds), oldest first, across Organizations: Cloud's sweep dispatches each
    /// again, as its first dispatch may have been lost. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn unclaimed(&self, before: i64) -> Result<Vec<Unclaimed>, RpcError> {
        self.storage.read(|tx| deployment::unclaimed(tx, before))
    }

    /// Record each of `pins`, a tag Deployment `deployment`'s claim left for `runner` to
    /// pin (`Claimed::tags`) and the `tag@sha256:…` its registry resolved it to, as what
    /// that Service runs, and keep it as what the tag points to now. A Service already
    /// pinned keeps its pin, so every attempt runs the first one. Returns what each runs.
    /// In-process only.
    ///
    /// # Errors
    /// Returns `conflict` once `runner` no longer holds it or prepared it,
    /// `invalid_argument` for a pin of another tag, or a storage error.
    pub fn pin_tags(
        &self,
        deployment: &DeploymentId,
        runner: &RunnerId,
        pins: &std::collections::BTreeMap<ployz_core::ServiceName, String>,
    ) -> Result<std::collections::BTreeMap<ployz_core::ServiceName, deployment::RanService>, RpcError>
    {
        self.storage
            .write(|tx| deployment::versions::pin_tags(tx, deployment, runner, pins))
    }

    /// Keep each of `observed`, a public tag and the `sha256:…` digest Cloud read from its
    /// registry, as what that tag points to for `organization` now. In-process only.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed digest, or a storage error.
    pub fn observe_images(
        &self,
        organization: &OrganizationId,
        observed: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| image_freshness::observe_all(tx, organization.as_str(), observed))
    }

    /// The Git Services Deployment `deployment` builds, each with its pinned commit,
    /// if any: what Cloud reads from GitHub for its runner. In-process only.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown Deployment, or a storage error.
    pub fn sources(&self, deployment: &DeploymentId) -> Result<Vec<GitSource>, RpcError> {
        self.storage.read(|tx| build::sources(tx, deployment))
    }

    /// Pin the commit each Git Service of Deployment `deployment` builds, by runtime
    /// Service name, as Cloud resolved it from its branch. A pinned commit never
    /// changes: a pin for a Service already pinned is ignored. Returns every source
    /// with its pin. `trusted` carries the Organization's members as Cloud read them:
    /// a Trusted pull request's commit pins only while its author is one, or when a bot
    /// opened it from the repository itself. Only worker attempt `attempt` that owns the
    /// Deployment pins. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` once the Deployment was replaced, cancelled or ended, or
    /// (`newer`) once a later attempt began, `invalid_argument` for a Service it doesn't build, a malformed commit or one
    /// its pull request doesn't admit, or a storage error.
    pub fn pin(
        &self,
        deployment: &DeploymentId,
        commits: &std::collections::BTreeMap<ployz_core::ServiceName, CommitSha>,
        trusted: &Trusted,
        attempt: &str,
    ) -> Result<Vec<GitSource>, RpcError> {
        // A transaction of its own, before the pin's: a pin refused for a commit its pull
        // request no longer admits keeps the trust it withdrew. Only the attempt that owns
        // the Deployment withdraws trust: an outranked pin's refusal rolls it back, so it
        // writes nothing. The pull request locks come before the Environment's.
        self.storage.write(|tx| {
            deployment::load(tx, deployment)?;
            let who = Actor::system(deployment::organization(tx, deployment)?);
            pull_request::withdraw_trust(tx, &who, trusted)?;
            build::pinner(tx, deployment, attempt).map(drop)
        })?;
        self.storage.write(|tx| {
            build::pin(tx, deployment, commits, trusted, attempt)?;
            build::sources(tx, deployment)
        })
    }

    /// Apply what Cloud observed of GitHub: a branch's head or a check suite's result,
    /// admitting the auto-deploys they call for. `trusted` says how many Servers the
    /// Organization has: none skips every auto-deploy. In-process only: never exposed
    /// over HTTPS.
    ///
    /// # Errors
    /// Returns `conflict` when a [`BranchHead`]'s base is no longer the Store's head
    /// (read [`Self::branch_head`] and compare again), `invalid_argument` for a
    /// malformed observation, or a storage error.
    pub fn system(
        &self,
        organization: &OrganizationId,
        event: &SystemEvent,
        trusted: &Trusted,
    ) -> Result<Written, RpcError> {
        self.storage
            .write(|tx| automation::system(tx, organization, event, trusted))
            .map(Written::Automated)
    }

    /// Each public tag an image Service with Auto-deploy on runs in the Organization, once,
    /// whose next digest lookup is due at `now`, seconds since the epoch. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn followed_tags(
        &self,
        organization: &OrganizationId,
        now: i64,
    ) -> Result<Vec<String>, RpcError> {
        self.storage
            .read(|tx| tag_follow::due(tx, organization, now))
    }

    /// The head of a branch the Store last saw, which Cloud compares a new head from.
    /// In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn branch_head(
        &self,
        organization: &OrganizationId,
        repository_id: RepositoryId,
        branch: &BranchName,
    ) -> Result<Option<CommitSha>, RpcError> {
        self.storage
            .read(|tx| automation::head(tx, organization, repository_id, branch))
    }

    /// The open pull requests into `branch` whose merge would land config: Cloud
    /// reports each that merged before it tells the Store about the push.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn awaiting_merge(
        &self,
        organization: &OrganizationId,
        repository_id: RepositoryId,
        branch: &BranchName,
    ) -> Result<Vec<PullRequestNumber>, RpcError> {
        let who = Actor::system(organization.clone());
        self.storage
            .read(|tx| pull_request::awaiting_merge(tx, &who, repository_id, branch))
    }

    /// Forget an Organization's configuration once it has no Project: what it
    /// created, what Cloud observed of its repositories, and its Build Order. Cloud's
    /// own Organization removal runs it. In-process only: no command reaches it.
    ///
    /// # Errors
    /// Returns `conflict` while the Organization has a Project, or a storage error.
    pub fn remove_organization(&self, who: &Actor) -> Result<OrganizationRemoved, RpcError> {
        self.storage
            .write(|tx| teardown::remove_organization(tx, who))
    }

    /// The Volumes a Deploy put on the Organization's Servers: exactly what
    /// [`SystemEvent::ClusterForgotten`] lets go of. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn applied_volumes(&self, who: &Actor) -> Result<Vec<AppliedVolume>, RpcError> {
        self.storage.read(|tx| teardown::applied_volumes(tx, who))
    }

    /// Hand a pinned Git build that hasn't started to GitHub run `run`: [`GithubRecorded::Refused`],
    /// with a cancel owed for a run Cloud dispatched, once the Deployment no longer takes
    /// it, it went to another run or Builder, or another attempt took the Deployment.
    /// In-process only.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown build, or a storage error.
    pub fn github_dispatched(
        &self,
        id: &GithubBuildId,
        github: &GithubRun,
    ) -> Result<GithubRecorded, RpcError> {
        self.storage
            .write(|tx| build::github_dispatched(tx, id, github))
    }

    /// Take up to `limit` runs Cloud owes a cancel, in any Organization, for the sweep:
    /// never-tried first, then the longest since its last try, each stamped as tried.
    /// In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_owed(&self, limit: u32) -> Result<Vec<GithubOwed>, RpcError> {
        self.storage.write(|tx| build::github_owed(tx, limit))
    }

    /// Reserve a pinned Git build that hasn't started for worker attempt `attempt`, before
    /// asking GitHub for its run. A build pinned before reservations fails instead
    /// ([`GithubAsked::Failed`]). In-process only.
    ///
    /// # Errors
    /// Returns `conflict` once it was reserved, handed off or passed on, or the
    /// Deployment no longer takes GitHub runs, `not_found` for an unknown build, or a
    /// storage error.
    pub fn github_ask(&self, id: &GithubBuildId, attempt: &str) -> Result<GithubAsked, RpcError> {
        self.storage.write(|tx| build::github_ask(tx, id, attempt))
    }

    /// Stop Deployment `deployment`'s GitHub builds for worker attempt `attempt`: fail each a run holds, owing a cancel for each
    /// run Cloud dispatched, and pass on each reservation. Returns every run still owed a
    /// cancel. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` when a newer attempt runs it or it still takes GitHub runs,
    /// `not_found` for an unknown Deployment, or a storage error.
    pub fn github_stop(
        &self,
        deployment: &DeploymentId,
        attempt: &RunnerId,
    ) -> Result<Vec<GithubOwed>, RpcError> {
        self.storage
            .write(|tx| build::github_stop(tx, deployment, attempt))
    }

    /// GitHub confirmed run `run_id` of build `id` is cancelled or ended: Cloud owes it
    /// no cancel. In-process only.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown build, or a storage error.
    pub fn github_cancel_confirmed(&self, id: &GithubBuildId, run_id: u64) -> Result<(), RpcError> {
        self.storage
            .write(|tx| build::github_cancel_confirmed(tx, id, run_id))
    }

    /// A Git build handed to GitHub. In-process only.
    ///
    /// # Errors
    /// Returns `not_found` unless GitHub holds it, held it, or passed it on, or a
    /// storage error.
    pub fn github_build(&self, id: &GithubBuildId) -> Result<GithubHandOff, RpcError> {
        self.storage.read(|tx| build::github_build(tx, id))
    }

    /// Check a runner's verified OIDC `claims` against GitHub build `id`.
    /// In-process only.
    ///
    /// # Errors
    /// Returns `unauthenticated` for a token of another repository, workflow, branch
    /// or run, or one GitHub didn't dispatch; `not_found` for an unknown build.
    pub fn github_authorize(
        &self,
        id: &GithubBuildId,
        claims: &GithubClaims,
    ) -> Result<GithubBuild, RpcError> {
        self.storage
            .read(|tx| build::github_authorize(tx, id, claims))
    }

    /// The automatic deploy rule GitHub build `id` builds under, if any, and whether
    /// Cloud follows the push's run or dispatches one.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown Deployment, or a storage error.
    pub fn github_rule(&self, id: &GithubBuildId) -> Result<Option<GithubRule>, RpcError> {
        self.storage.read(|tx| build::github_rule(tx, id))
    }

    /// Whether `image`, which a person's Deploy under the automatic deploy rule would
    /// reuse for GitHub build `id`, carries proof a Server takes under the rule's
    /// current generation. In-process only.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown Deployment, or a storage error.
    pub fn github_proven(&self, id: &GithubBuildId, image: &str) -> Result<bool, RpcError> {
        self.storage.read(|tx| build::github_proven(tx, id, image))
    }

    /// Run `claims` names takes every build it holds that pins `commit` in its one
    /// check-in, or waits.
    ///
    /// # Errors
    /// `not_found` when `late` and it holds no such build, `conflict` once it checked in.
    pub fn github_close_cohort(
        &self,
        claims: &GithubClaims,
        commit: &str,
        late: bool,
    ) -> Result<GithubCohort, RpcError> {
        self.storage
            .write(|tx| build::github_close_cohort(tx, claims, commit, late))
    }

    /// Which Deployment asks GitHub to run push run `run_id` again from `attempt`.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_claim_rerun(&self, run_id: u64, attempt: u64) -> Result<GithubRerun, RpcError> {
        self.storage
            .write(|tx| build::github_claim_rerun(tx, run_id, attempt))
    }

    /// Whether run `run_id` took its builds in one check-in.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_cohort_closed(&self, run_id: u64) -> Result<bool, RpcError> {
        self.storage
            .read(|tx| build::github_cohort_closed(tx, run_id))
    }

    /// Worker attempt `attempt` recorded how Deployment `deployment`'s builds started.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_starts_recorded(
        &self,
        deployment: &DeploymentId,
        attempt: &str,
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| build::github_starts_recorded(tx, deployment, attempt))
    }

    /// Whether run `run_id` still holds a build without its final report.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_run_open(&self, run_id: u64) -> Result<bool, RpcError> {
        self.storage.read(|tx| build::github_run_open(tx, run_id))
    }

    /// What GitHub build `id` builds. In-process only: only the authorized runner
    /// receives it.
    ///
    /// # Errors
    /// Returns `not_found` for an unknown build, or a storage error.
    pub fn github_input(&self, id: &GithubBuildId) -> Result<GithubInput, RpcError> {
        self.storage.read(|tx| build::github_input(tx, id))
    }

    /// Run `run_id` of GitHub build `id` checked in with `grant`. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` when it already checked in or is no longer wanted.
    pub fn github_check_in(
        &self,
        id: &GithubBuildId,
        run_id: u64,
        grant: &GithubGrant,
    ) -> Result<(), RpcError> {
        self.storage
            .write(|tx| build::github_check_in(tx, id, run_id, grant))
    }

    /// Take a batch of run `run_id`'s log; returns how many lines it took so far.
    /// In-process only.
    ///
    /// # Errors
    /// Returns `conflict` before check-in, after the final report or the build
    /// ended, or when lines before the batch are missing.
    pub fn github_report(
        &self,
        id: &GithubBuildId,
        run_id: u64,
        report: &GithubReport,
    ) -> Result<u64, RpcError> {
        self.storage
            .write(|tx| build::github_report(tx, id, run_id, report))
    }

    /// End GitHub build `id` from its run `run_id`'s own check-in, while that run holds it
    /// and the run's attempt owns the Deployment. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` once the build ended, another run or Builder holds it, or a
    /// newer attempt runs the Deployment.
    pub fn github_run_end(
        &self,
        id: &GithubBuildId,
        run_id: u64,
        end: &GithubEnd,
    ) -> Result<BuildStatus, RpcError> {
        self.storage
            .write(|tx| build::github_run_end(tx, id, run_id, end))
    }

    /// End GitHub build `id` for its run `run_id`, for worker attempt `attempt` that owns
    /// the Deployment, owing the run a cancel in the same write with `owe`. In-process
    /// only.
    ///
    /// # Errors
    /// Returns `conflict` once the build ended or another run or Builder holds it, or,
    /// with `newer`, when another attempt owns the Deployment.
    pub fn github_settle(
        &self,
        id: &GithubBuildId,
        run_id: u64,
        end: &GithubEnd,
        attempt: &str,
        owe: bool,
    ) -> Result<GithubSettled, RpcError> {
        self.storage
            .write(|tx| build::github_settle(tx, id, run_id, end, attempt, owe))
    }

    /// Worker attempt `attempt` begins running Deployment `deployment`: numbered after
    /// every attempt that began before, it owns the Deployment's GitHub runs, taking them
    /// over from those it outranks. Beginning again answers the same number.
    /// In-process only.
    ///
    /// # Errors
    /// Returns `conflict`, with `newer`, when a later attempt began or another runner
    /// claimed the Deployment, `not_found` for an unknown Deployment, or a storage error.
    pub fn github_begin(&self, deployment: &DeploymentId, attempt: &str) -> Result<u64, RpcError> {
        self.storage
            .write(|tx| build::github_begin(tx, deployment, attempt))
    }

    /// Every run Deployment `deployment` still owes a cancel. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_owed_by(&self, deployment: &DeploymentId) -> Result<Vec<GithubOwed>, RpcError> {
        self.storage
            .read(|tx| build::github_owed_by(tx, deployment))
    }

    /// End build `id` before any run took it (`end`), for worker attempt `attempt`, owing
    /// run `owe` a cancel in the same write: a run Cloud dispatched whose record never
    /// landed, which can then never hold the build. In-process only.
    ///
    /// # Errors
    /// Returns `conflict` once the build started or ended, or, with `newer`, when another
    /// attempt owns the Deployment, owing nothing.
    pub fn github_pass_on(
        &self,
        id: &GithubBuildId,
        end: &GithubEnd,
        owe: Option<&GithubRun>,
        attempt: &str,
    ) -> Result<GithubSettled, RpcError> {
        self.storage
            .write(|tx| build::github_pass_on(tx, id, end, owe, attempt))
    }

    /// Deployment `deployment`'s builds still on GitHub. In-process only.
    ///
    /// # Errors
    /// Returns a storage error.
    pub fn github_outstanding(
        &self,
        deployment: &DeploymentId,
    ) -> Result<Vec<GithubBuild>, RpcError> {
        self.storage
            .read(|tx| build::github_outstanding(tx, deployment))
    }
}
