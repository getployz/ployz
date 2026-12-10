//! `read`'s queries, registered once in the [`queries!`] table: each row is a
//! [`Query`] variant, its [`View`] variant, and the call that answers it.

use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

pub use crate::canvas::{CanvasQuery, CanvasView};
pub use crate::config_item::query::{
    ConfigItemQuery, ConfigItemView, ConfigListing, ConfigMountChange, ConfigsQuery, ConfigsView,
};
pub use crate::deployment::query::{
    AppliedRoute, DeploymentQuery, DeploymentsQuery, DeploymentsView, NamespaceQuery,
    NamespaceView, NamespacesQuery, NamespacesView, Needs, NumberedDeploymentQuery, OwnedNamespace,
    PlanQuery, PlanView, RouteKind, Unresolved, Unsigned,
};
pub use crate::deployment::uploads::{HeldUpload, UploadsQuery, UploadsView};
pub use crate::review::diff::DiffQuery;
pub use crate::review::history::{HistoryPreview, HistoryPreviewQuery, HistoryQuery, HistoryView};
pub use crate::review::sealed::{SealedNamesQuery, SealedNamesView};
pub use crate::sealing_targets::{
    SealingService, SealingTargetsQuery, SealingTargetsView, SyncSealingTarget,
};
pub use crate::service::query::{
    Rollout, RolloutEffect, RolloutStage, ServiceListing, ServiceQuery, ServiceReference,
    ServiceView, ServicesQuery, ServicesView, SourceKind,
};
pub use crate::settings::query::{EnvironmentQuery, EnvironmentView, SettingDefault, SettingRow};
pub use crate::template::{TemplatePlanQuery, TemplatePlanView};
pub use crate::volume::query::{
    BornVolume, RemovalsQuery, RemovalsView, RestoreListing, RestoreState, RestoredBackup,
    VolumeListing, VolumeQuery, VolumeView, VolumesQuery, VolumesView,
};

use crate::Call;
use crate::command::tagged_decode;
use crate::storage::Tx;

/// A [`Query`], or one of its payloads, and the view it answers with.
pub trait Ask: Serialize {
    /// The result `read` returns for it: a [`View`] variant's payload, unboxed, or
    /// [`View`] itself for a whole [`Query`].
    type View;

    /// Answer it in `at`'s transaction.
    ///
    /// # Errors
    /// What answering it refuses.
    #[doc(hidden)]
    fn answer(&self, at: &mut Call<'_>) -> Result<Self::View, RpcError>;

    /// The whole query, tagged, as `read` takes it over HTTPS.
    fn to_query(&self) -> Value;

    /// Its answer out of a [`View`], as this query's own.
    ///
    /// # Errors
    /// `internal` for a view of another query.
    fn view(view: View) -> Result<Self::View, RpcError>;
}

/// The View variant's type: boxed when the row says `as *`.
macro_rules! view_type {
    ($answer:ty) => { $answer };
    ($answer:ty, *) => { Box<$answer> };
}

/// Register every query. A row reads `/// doc` `Variant(Payload) -> View [as *] =>
/// CALL;`, where `CALL` answers it with the names bound in the table's header.
macro_rules! queries {
    (
        |$tx:ident, $who:ident, $trusted:ident, $q:ident|
        $(
            $(#[doc = $doc:literal])*
            $variant:ident($payload:ty) -> $answer:ty $(as $unbox:tt)? => $call:expr;
        )*
    ) => {
        /// One question about authored configuration, answered from one consistent state.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
        #[serde(tag = "query", rename_all = "snake_case")]
        #[ts(rename = "ConfigQuery")]
        pub enum Query {
            $($(#[doc = $doc])* $variant($payload),)*
        }

        /// A [`Query`]'s answer, under the query's name.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
        #[serde(tag = "view", rename_all = "snake_case")]
        #[ts(rename = "ConfigView")]
        pub enum View {
            $($(#[doc = $doc])* $variant(view_type!($answer $(, $unbox)?)),)*
        }

        impl Query {
            /// Decode a query a caller sent.
            ///
            /// # Errors
            /// Where it does not fit, inside its payload too, and what fits there;
            /// never a value it holds.
            pub fn decode(mut value: Value) -> Result<Self, ployz_core::decode::DecodeError> {
                tagged_decode!(value, "query", [$($variant),*])
            }
        }

        impl Ask for Query {
            type View = View;

            fn answer(&self, at: &mut Call<'_>) -> Result<View, RpcError> {
                match self {
                    $(Self::$variant(query) => {
                        query.answer(at).map(|answer| View::$variant(answer.into()))
                    })*
                }
            }

            fn to_query(&self) -> Value {
                serde_json::to_value(self).expect("queries are JSON")
            }

            fn view(view: View) -> Result<View, RpcError> {
                Ok(view)
            }
        }

        $(
            impl Ask for $payload {
                type View = $answer;

                fn answer(&self, at: &mut Call<'_>) -> Result<$answer, RpcError> {
                    let $q = self;
                    let $tx: &mut dyn Tx = &mut *at.tx;
                    let ($who, $trusted) = (at.who, at.trusted);
                    let _ = ($trusted, $q);
                    $call
                }

                fn to_query(&self) -> Value {
                    serde_json::to_value(Query::$variant(self.clone())).expect("queries are JSON")
                }

                fn view(view: View) -> Result<$answer, RpcError> {
                    match view {
                        View::$variant(answer) => Ok($($unbox)? answer),
                        _ => Err(crate::error::internal("The Store answered another query")),
                    }
                }
            }
        )*
    };
}

queries! {
    |tx, who, trusted, q|
    /// An Environment's canvas snapshot: compact Settings, Services, Diff, Volumes, Configs, Namespace and Rule in one transaction.
    Canvas(CanvasQuery) -> CanvasView as * => crate::canvas::canvas(tx, who, trusted, q);
    /// An Environment's Settings.
    Environment(EnvironmentQuery) -> EnvironmentView
        => crate::settings::query::environment(tx, who, q);
    /// What Publish would save and Deploy would apply.
    Diff(DiffQuery) -> crate::DiffView => crate::review::diff::diff(tx, who, trusted, q);
    /// Immutable Saved revisions and their redacted summaries.
    History(HistoryQuery) -> HistoryView => crate::review::history::history(tx, who, q);
    /// What Restore or Undo would stage and overwrite in the draft.
    HistoryPreview(HistoryPreviewQuery) -> HistoryPreview => crate::review::history::preview(tx, who, q, trusted);
    /// The variable names under which an Environment's Containers may hold Sealed values.
    SealedNames(SealedNamesQuery) -> SealedNamesView => crate::review::sealed::names_view(tx, who, q);
    /// Where a write's secrets land, for a CLI that seals them itself.
    SealingTargets(SealingTargetsQuery) -> SealingTargetsView
        => crate::sealing_targets::targets(tx, who, q);
    /// What a Deploy would ship, from authored state alone.
    Plan(PlanQuery) -> PlanView => crate::deployment::query::plan(tx, who, trusted, q);
    /// An Environment's automatic deploy rule, and what a Device signs its next approval over.
    Rule(crate::RuleQuery) -> crate::RuleView as * => crate::auto_rule::view(tx, who, trusted, q);
    /// One page of an Environment's Deployments.
    Deployments(DeploymentsQuery) -> DeploymentsView as *
        => crate::deployment::query::page(tx, who, q);
    Deployment(DeploymentQuery) -> crate::DeploymentView as *
        => crate::deployment::view(tx, who, &q.id);
    /// One Deployment, by its number in an Environment.
    NumberedDeployment(NumberedDeploymentQuery) -> crate::DeploymentView as *
        => crate::deployment::query::numbered(tx, who, q);
    /// Which uploads Cloud holds still build something.
    Uploads(UploadsQuery) -> UploadsView => crate::deployment::uploads::uploads(tx, who, q);
    /// One Git build of a Deployment, with its log.
    BuildLog(crate::BuildLogQuery) -> crate::BuildLogView
        => crate::deployment::build_log(tx, who, q);
    /// An Environment's Services.
    Services(ServicesQuery) -> ServicesView => crate::service::query::services(tx, who, q);
    Service(ServiceQuery) -> ServiceView
        => crate::service::query::service(tx, who, trusted, q);
    /// Where an Environment runs on the Servers.
    Namespace(NamespaceQuery) -> NamespaceView
        => crate::deployment::query::namespace(tx, who, q);
    /// Every Namespace the Organization's Environments own.
    Namespaces(NamespacesQuery) -> NamespacesView
        => crate::deployment::query::namespaces(tx, who);
    /// An Environment's public domains.
    Domains(crate::DomainsQuery) -> crate::DomainsView
        => crate::domain::domains(tx, who, q, trusted);
    /// One public domain, which Cloud observes afresh first.
    Domain(crate::DomainQuery) -> crate::DomainView => crate::domain::domain(tx, who, q, trusted);
    /// An Environment's Volumes.
    Volumes(VolumesQuery) -> VolumesView => crate::volume::query::volumes(tx, who, q);
    Volume(VolumeQuery) -> VolumeView as * => crate::volume::query::volume(tx, who, q);
    /// The deployed Volumes a full Deploy would remove.
    Removals(RemovalsQuery) -> RemovalsView => crate::volume::query::removals(tx, who, q);
    /// An Environment's Configs.
    Configs(ConfigsQuery) -> ConfigsView => crate::config_item::query::configs(tx, who, q);
    /// One Config, with its files' text.
    Config(ConfigItemQuery) -> ConfigItemView => crate::config_item::query::config(tx, who, q);
    BuildOrder(crate::BuildOrderQuery) -> crate::BuildOrderView
        => crate::builders::build_order(tx, who);
    /// The Organization's regions and the names they show as.
    Regions(crate::RegionsQuery) -> crate::RegionsView => crate::region::view(tx, who, q);
    /// The key a new region with this name takes, or the region that already has it.
    NewRegion(crate::NewRegionQuery) -> crate::NewRegionView
        => crate::region::new_view(tx, who, q);
    /// What syncing one Environment's changes into another of its Project would stage.
    Sync(crate::SyncQuery) -> crate::SyncView => crate::branch::sync_view(tx, who, q);
    /// A Project's Environments.
    Environments(crate::EnvironmentsQuery) -> crate::EnvironmentsView
        => crate::teardown::environments(tx, who, q);
    /// The Organization's Projects.
    Projects(crate::ProjectsQuery) -> crate::ProjectsView => crate::teardown::projects(tx, who);
    /// The Docker Volumes a Git push may delete, consented to when they were saved.
    Consented(crate::ConsentedQuery) -> crate::ConsentedView
        => crate::removal::consented(tx, who);
    /// The Environments whose removal Deployment may be admitted now.
    Due(crate::DueQuery) -> Vec<crate::Due> => crate::removal::due(tx, who);
    /// What a finished removal left on old servers.
    Removed(crate::RemovedQuery) -> crate::RemovedView
        => crate::removal::mark::residuals(tx, who, &q.id)
            .map(|(residuals, deletes_at)| crate::RemovedView { residuals, deletes_at });
    Trash(crate::TrashQuery) -> crate::TrashView => crate::removal::trash(tx, who);
    /// A Project's PR plans.
    PrPlans(crate::PrPlansQuery) -> crate::PrPlansView
        => crate::pull_request::plans(tx, who, q);
    /// A pull request's PR Environments and GitHub check.
    PullRequest(crate::PullRequestQuery) -> crate::PullRequestView
        => crate::pull_request::view(tx, who, q);
    /// A repository's previews in a Project: each pull request's, the cap, the settings.
    Previews(crate::PreviewsQuery) -> crate::PreviewsView
        => crate::pull_request::previews(tx, who, trusted, q);
    /// Which of a Server's preview Namespaces are open: Cloud closes the others there.
    OpenPreviews(crate::OpenPreviewsQuery) -> crate::OpenPreviewsView
        => crate::pull_request::open_previews(tx, who, q);
    /// What signing a repository's preview rule takes.
    PreviewRule(crate::PreviewRuleQuery) -> crate::PreviewRuleView as *
        => crate::pull_request::preview_rule(tx, who, trusted, q);
    /// The signed versions kept for one spec of a Service.
    Versions(crate::VersionsQuery) -> crate::VersionsView
        => crate::deployment::versions::versions(tx, who.organization.as_str(), q);
    /// The last version a person approved of each named Service, with the spec it ran.
    Parent(crate::ParentQuery) -> crate::ParentView
        => crate::deployment::versions::parents(tx, who, trusted, q);
    /// What each named Service runs now, with every signed version kept for it.
    Running(crate::RunningQuery) -> crate::RunningView
        => crate::deployment::versions::running(tx, who, trusted, q);
    /// Each Git Service's Running and Latest.
    Sources(crate::SourcesQuery) -> crate::SourcesView
        => crate::build::states(tx, who, q);
    /// Plan an application template into an atomic Batch, sealing slots, and groups.
    TemplatePlan(TemplatePlanQuery) -> TemplatePlanView
        => crate::template::plan_query(tx, who, q);
    /// Plan a project file into its Environment: what differs, what it removes, and
    /// the edits since its last apply that it overwrites.
    ProjectPlan(crate::ProjectPlanQuery) -> crate::ProjectPlanView
        => crate::project_plan::plan_query(tx, who, q);
    /// What an Environment last applied from its project file, and what it set.
    Applied(crate::AppliedQuery) -> crate::AppliedView
        => crate::project_plan::applied_query(tx, who, q);
}
