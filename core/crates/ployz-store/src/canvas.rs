//! Unified canvas snapshot: the seven Environment views the dashboard canvas reads,
//! answered from one `REPEATABLE READ READ ONLY` transaction with shared `scope::environment()`,
//! `review::review()`, policies, and namespace, plus compact Settings with shared `service_defaults`.

use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::auto_rule::{self, RuleContext, RuleView};
use crate::config_item::query::{ConfigsView, configs_with_review};
use crate::deployment::query::{NamespaceView, namespace_with_head};
use crate::id::Revision;
use crate::review::{self, DiffView};
use crate::scope::{self, EnvironmentRef, EnvironmentSummary};
use crate::service::query::{ServicesView, services_with_review};
use crate::settings::query::{
    EnvironmentView, SettingDefault, compact_environment, service_defaults,
};
use crate::storage::Tx;
use crate::volume::query::{VolumesView, volumes_with_review};
use crate::{Actor, Trusted};

/// Read every Config Store view the dashboard canvas needs for one Environment in one snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CanvasQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

/// One Environment's canvas snapshot: compact Settings (`settings` holds only non-default rows and
/// rows with a `note`; `service_defaults` supplies omitted Service Setting defaults once), Services,
/// Diff, Volumes, Configs, Namespace, and automatic deploy rule status (omitting lowered `rule.target`
/// and `rule.volumes` which signing fetches separately).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct CanvasView {
    /// The Environment, at the revision read.
    pub environment: EnvironmentSummary,
    /// The latest Saved revision, if anything was ever published.
    pub saved: Option<Revision>,
    pub settings: EnvironmentView,
    pub services: ServicesView,
    pub diff: DiffView,
    pub volumes: VolumesView,
    pub configs: ConfigsView,
    pub namespace: NamespaceView,
    pub rule: RuleView,
    pub service_defaults: Vec<SettingDefault>,
}

pub(crate) fn canvas(
    tx: &mut dyn Tx,
    who: &Actor,
    trusted: &Trusted,
    query: &CanvasQuery,
) -> Result<CanvasView, RpcError> {
    let environment = scope::environment(tx, who, &query.environment)?;
    let review = review::review(tx, &environment)?;
    let policies = crate::policy::load_all(tx, &environment.summary.id)?;
    let (kept_namespace, namespace_id) =
        crate::deployment::resolve_namespace(tx, who, &environment.summary)?;

    let settings = compact_environment(&environment, &policies)?;
    let services = services_with_review(tx, &environment, &review)?;
    let volumes = volumes_with_review(tx, &environment, &review, kept_namespace.as_ref())?;
    let configs = configs_with_review(&environment, &review)?;
    let namespace = namespace_with_head(tx, &environment, namespace_id.clone(), &review.head)?;
    let rule = auto_rule::view_with(
        tx,
        who,
        &environment,
        Some(trusted),
        RuleContext {
            namespace: namespace_id,
            saved: review.saved.as_ref().map(|saved| &saved.intent),
            version: None,
            policies: &policies,
            include_target: false,
        },
    )?;
    let diff = review::diff::diff_with_review(tx, &environment, trusted, review)?;

    Ok(CanvasView {
        environment: environment.summary,
        saved: diff.saved,
        settings,
        services,
        diff,
        volumes,
        configs,
        namespace,
        rule,
        service_defaults: service_defaults(),
    })
}
