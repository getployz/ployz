//! Review: the Environment Change Set `diff` shows, the Saved revisions Publish
//! writes, and the version that binds a review to the bases it was computed on.
//!
//! A version names the Working revision, the latest Saved revision and the Head
//! (what the Change Set compares against). Publish and Discard recompute the review
//! under the Environment's lock and refuse a version that no longer matches.

pub(crate) mod approval;
mod authored;
pub(crate) mod diff;
pub(crate) mod history;
pub(crate) mod publish;
mod required;
pub(crate) mod saved;
pub(crate) mod sealed;
mod version;

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::config::{
    At, ChangeKind, ChangeSetInput, EnvironmentNodeType, Place, ReviewComparisonRole,
    ReviewLifecycleKind, ReviewNodeIdentity, ReviewNodeProjection, ReviewStateProjection, RowId,
    SavedConfigIntent, SavedEnvironmentIntent, SavedServiceIntent, SavedVolumeIntent,
    ServiceSettingChange, ServiceSource, Setting, canonicalize_environment_intent,
    compile_environment_intent, project_environment_changes,
};
use ployz_core::{Region, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

pub use approval::{DestructiveEffect, DestructiveKind};
pub(crate) use approval::{
    Gate, Moving, Pruning, TakingOff, approve, approve_latest, approve_move, approve_retry,
    move_asks,
};
pub use required::{ApprovalOperation, ApprovalRequired, ApprovalSubject, OperationVerb};
pub(crate) use saved::{Saved, latest_saved};
pub use version::ReviewVersion;

use crate::Actor;
use crate::error::{self, Confirmation};
use crate::git::GitSetting;
use crate::id::{EnvironmentId, Hostname, Revision};
use crate::scope::{Environment, EnvironmentSummary};
use crate::settings::{ServiceSetting, SettingPath};
use crate::storage::Tx;
use authored::public_setting;

/// An Environment's staged changes, grouped by node, and the version to act on them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct DiffView {
    pub environment: EnvironmentSummary,
    /// Pass back to `deploy` or `discard` to act on exactly this review.
    pub version: String,
    /// The latest Saved revision, if anything was ever published.
    pub saved: Option<Revision>,
    /// Whether Saved State already holds this Working State.
    #[serde(rename = "holds_staged")]
    pub published: bool,
    pub changes: Vec<NodeChange>,
    /// The Environment's default region, when the next Deploy changes where its
    /// Services run. No node holds it, so no row of `changes` names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub region: Option<RegionChange>,
    /// How many changes there are, counting each node, each Setting and the region.
    pub total_count: usize,
    /// Working State compared with the latest Saved revision, without Introduction fallback.
    #[serde(default)]
    #[ts(as = "Option<Vec<NodeChange>>", optional)]
    pub draft_changes: Vec<NodeChange>,
    /// How many changes an explicit Save records, independent of the deployment
    /// comparison: each node and Setting of `draft_changes`, and the change `region`
    /// names until Saved State holds it.
    #[serde(default)]
    #[ts(as = "Option<usize>", optional)]
    pub draft_count: usize,
    /// The default region of the latest Saved revision and of Working State, when they
    /// differ: a bare replica count of `draft_changes` runs in them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub draft_region: Option<RegionChange>,
    /// Whether every Deploy of the latest Saved revision ran nothing, so none of what it
    /// saved reached a Server. Its draft reversals are changes that never ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub saved_ran_nothing: bool,
    /// What deploying Working State destroys of Applied State and of what the Deployment
    /// in flight puts in place, sorted; empty when nothing.
    #[serde(default)]
    #[ts(as = "Option<Vec<DestructiveEffect>>", optional)]
    pub effects: BTreeSet<DestructiveEffect>,
    /// Each reference in Working State to a Service or variable that isn't there.
    #[serde(default)]
    #[ts(as = "Option<Vec<crate::BrokenReference>>", optional)]
    pub broken: Vec<crate::BrokenReference>,
    /// Who staged each change people wrote: first the rows the review lists, then rows
    /// staged before that it no longer lists.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::Staged>>", optional)]
    pub staged_by: Vec<crate::Staged>,
}

/// An Environment's default region on both sides of a comparison.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RegionChange {
    /// The region its Services ran in before; none is default.
    pub before: Option<Region>,
    /// The region they run in after; none is default.
    pub after: Option<Region>,
}

/// Whether two Environment regions are one, a stored none being default.
pub(crate) fn same_region(a: Option<&Region>, b: Option<&Region>) -> bool {
    a.cloned().unwrap_or_default() == b.cloned().unwrap_or_default()
}

impl RegionChange {
    /// Where the Services ran and where they run next, as people read it.
    #[must_use]
    pub fn sides(&self) -> [String; 2] {
        [&self.before, &self.after].map(|region| region.clone().unwrap_or_default().to_string())
    }
}

impl DiffView {
    /// Whether nothing is staged: no node, no Setting and no region.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.region.is_none()
    }

    /// One review list with runtime rows and otherwise hidden draft reversals.
    #[must_use]
    pub fn review_changes(&self) -> Vec<NodeChange> {
        let mut changes = self.changes.clone();
        for draft in &self.draft_changes {
            let Some(current) = changes
                .iter_mut()
                .find(|current| current.node == draft.node)
            else {
                changes.push(draft.clone());
                continue;
            };
            if current.lifecycle != ReviewLifecycleKind::Update {
                continue;
            }
            for row in &draft.settings {
                if !current
                    .settings
                    .iter()
                    .any(|runtime| runtime.path == row.path)
                {
                    current.settings.push(row.clone());
                }
            }
            if draft.lifecycle != ReviewLifecycleKind::Update {
                current.lifecycle = draft.lifecycle;
                current.comparison = Some(ReviewComparisonRole::Saved);
            }
        }
        by_name(&mut changes);
        changes
    }

    /// How many changes a review lists: each node and each Setting of
    /// [`Self::review_changes`], and the region.
    #[must_use]
    pub fn review_count(&self) -> usize {
        self.review_changes()
            .iter()
            .map(|change| {
                change.settings.len() + usize::from(change.lifecycle != ReviewLifecycleKind::Update)
            })
            .sum::<usize>()
            + usize::from(self.region.is_some())
    }

    /// The draft reversals on nodes with no deploy change: saved changes the draft no
    /// longer holds, which a discard naming the node brings back.
    #[must_use]
    pub fn reversals(&self) -> Vec<NodeChange> {
        self.draft_changes
            .iter()
            .filter(|draft| !self.changes.iter().any(|change| change.node == draft.node))
            .cloned()
            .collect()
    }
}

/// What happens to one node, and its changed Settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct NodeChange {
    /// The node's type and ID.
    #[serde(flatten)]
    pub node: ReviewNodeIdentity,
    pub name: String,
    /// Its own Sync row, which joins it to what moved it.
    pub row: RowId,
    pub lifecycle: ReviewLifecycleKind,
    /// What `settings` compare against; `None` when nothing exists to compare.
    pub comparison: Option<ReviewComparisonRole>,
    /// Its changed Settings, by `SERVICE.SETTING` path.
    pub settings: Vec<ServiceSettingChange>,
    /// What the change does to Volume data: `deleted` for a Volume it removes that is
    /// deployed or mounted by a Deployment in flight, `kept` for a Service that stops
    /// mounting a Volume that stays.
    pub data: Option<DataEffect>,
    /// For a Config changed in place, the deployed Services mounting it: they restart
    /// to take its new files.
    #[serde(default)]
    pub restarts: Vec<ployz_core::ServiceName>,
    /// Domains it opens to anyone: added beside a domain behind Ployz login, or with
    /// their own login taken off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub public_domains: Vec<String>,
}

impl NodeChange {
    /// Its path as a whole node: the Service's name, `volumes.NAME` or `configs.@ID`.
    #[must_use]
    pub fn path(&self) -> String {
        match self.node.node_type {
            EnvironmentNodeType::Service => self.name.clone(),
            EnvironmentNodeType::Volume => format!("volumes.{}", self.name),
            EnvironmentNodeType::Config => format!("configs.@{}", self.node.id),
        }
    }

    /// Each Setting row of `changes`, by path, as people read them shown together.
    #[must_use]
    pub fn labels(changes: &[Self]) -> BTreeMap<String, String> {
        let paths: Vec<String> = changes
            .iter()
            .flat_map(|change| change.settings.iter().map(|row| row.path.clone()))
            .collect();
        let shown = Self::shown_paths(changes, &paths);
        paths.into_iter().zip(shown).collect()
    }

    /// `paths`, shown together, as people read them: each Config, and each mount
    /// whichever Service holds it, by the name `changes` know its id by, as
    /// [`ployz_core::config::shown_paths`] reads them.
    #[must_use]
    pub fn shown_paths(changes: &[Self], paths: &[String]) -> Vec<String> {
        Self::shown_paths_by(paths, |id| Self::config_named(changes, id))
    }

    /// `paths`, shown together, naming each Config by `name(id)`.
    #[must_use]
    pub fn shown_paths_by(
        paths: &[String],
        name: impl Fn(&str) -> Option<ployz_core::ConfigName>,
    ) -> Vec<String> {
        let named: Vec<_> = paths
            .iter()
            .map(|path| {
                let id = path
                    .split_once("configs.@")
                    .map(|(_, rest)| rest.split_once('.').map_or(rest, |(id, _)| id));
                (path.as_str(), id.and_then(&name))
            })
            .collect();
        let named: Vec<_> = named
            .iter()
            .map(|(path, name)| (*path, name.as_ref()))
            .collect();
        ployz_core::config::shown_paths(&named)
    }

    /// The name `changes` know the Config `id` by, from its own change or a mount of it.
    #[must_use]
    pub fn config_named(changes: &[Self], id: &str) -> Option<ployz_core::ConfigName> {
        changes.iter().find_map(|change| {
            if change.node.node_type == EnvironmentNodeType::Config && change.node.id == id {
                return ployz_core::ConfigName::parse(&change.name).ok();
            }
            change.settings.iter().find_map(|row| {
                let (_, mounted) = row.path.rsplit_once(".configs.@")?;
                (mounted == id).then(|| row.config_name.clone()).flatten()
            })
        })
    }
}

/// What a staged change does to data on the Servers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DataEffect {
    /// Deploying it deletes a Volume's data, once each loss is accepted by name.
    Deleted,
    /// A Volume is detached, and it keeps its data.
    Kept,
}

/// What the Change Set compares Working State against: the submitted Deployment's
/// Saved revision, else Applied State.
pub(crate) struct Head {
    pub(crate) token: String,
    pub(crate) intent: SavedEnvironmentIntent,
    pub(crate) applied: SavedEnvironmentIntent,
    /// The region each applied node was deployed in, by node ID: none for a Service
    /// deployed with no default region.
    pub(crate) regions: BTreeMap<String, Option<Region>>,
    /// Every Deployment in flight, newest first.
    pub(crate) in_flight: Vec<InFlight>,
    /// The Services a Deployment of unknown outcome since the last applied Deployment
    /// of every Service may have started: its runner lost track of it, so they may run though Applied State
    /// lacks them. A Service comes once for each such Deployment.
    pub(crate) may_run: Vec<SavedServiceIntent>,
}

/// What a Deployment in flight puts in place: its target nodes as its Saved revision
/// holds them.
pub(crate) struct InFlight {
    pub(crate) cluster_domain: Option<Hostname>,
    /// The default region of its Saved revision, which its Services deploy in.
    pub(crate) region: Option<Region>,
    pub(crate) services: Vec<SavedServiceIntent>,
    pub(crate) volumes: Vec<SavedVolumeIntent>,
    pub(crate) configs: Vec<SavedConfigIntent>,
    /// The ID of each node it removes.
    pub(crate) removes: BTreeSet<String>,
}

/// A review and the bases it was computed on.
pub(crate) struct Review {
    pub(crate) view: DiffView,
    pub(crate) saved: Option<Saved>,
    pub(crate) head: Head,
}

pub(crate) fn review(tx: &mut dyn Tx, environment: &Environment) -> Result<Review, RpcError> {
    let id = &environment.summary.id;
    let saved = latest_saved(tx, id)?;
    let head = crate::deployment::head(tx, environment)?;
    let before = Before::of(tx, environment, saved.as_ref(), &head)?;
    let deployed = approval::deployed(&head);
    let mut view = compare(environment, saved.as_ref(), &head, &deployed, &before)?;
    view.effects = approval::effects_of(tx, (id, &head), (&deployed, &environment.working))?;
    let saved_intent = saved.as_ref().map(|saved| &saved.intent);
    let names = crate::config_item::names_in(
        &[&environment.working, &head.intent, &head.applied]
            .into_iter()
            .chain(saved_intent)
            .collect::<Vec<_>>(),
    );
    view.broken = crate::rules::broken_in(environment, names);
    let baseline = before
        .saved
        .unwrap_or_else(|| crate::scope::empty(environment.summary.name.as_str()));
    let draft = saved_comparison(environment, &baseline, &[])?;
    let region_moved = !same_region(
        baseline.region.as_ref(),
        environment.working.region.as_ref(),
    );
    let region_unsaved = view.region.is_some() && region_moved;
    view.draft_region = region_moved.then(|| RegionChange {
        before: baseline.region.clone(),
        after: environment.working.region.clone(),
    });
    view.draft_changes = draft.changes;
    view.draft_count = draft.total_count + usize::from(region_unsaved);
    // Only staged changes or draft reversals are worded by it.
    if let Some(saved) = &saved
        && (view.total_count > 0 || view.draft_count > 0)
    {
        view.saved_ran_nothing = crate::deployment::only_ran_nothing(tx, id, saved.revision)?;
    }
    by_name(&mut view.changes);
    by_name(&mut view.draft_changes);
    view.staged_by = crate::staged::of(tx, id, &view)?;
    Ok(Review { view, saved, head })
}

const REGION_ROW: &str = "region";

fn row_keys(change: &NodeChange) -> impl Iterator<Item = (String, String)> + '_ {
    let lineage = change.row.lineage();
    let node = change.path();
    let whole = (change.lifecycle != ReviewLifecycleKind::Update)
        .then(|| (format!("{lineage}:node"), node.clone()));
    let settings = (change.lifecycle == ReviewLifecycleKind::Update)
        .then_some(&change.settings)
        .into_iter()
        .flatten()
        .map(move |row| {
            let place = row
                .path
                .strip_prefix(&node)
                .and_then(|rest| rest.strip_prefix('.'))
                .unwrap_or(&row.path);
            (format!("{lineage}:{place}"), row.path.clone())
        });
    whole.into_iter().chain(settings)
}

pub(crate) fn changed_rows(
    before: &SavedEnvironmentIntent,
    after: &SavedEnvironmentIntent,
) -> Result<BTreeSet<String>, RpcError> {
    let mut keys: BTreeSet<String> = authored::compare(before, after, &[])?
        .changes
        .iter()
        .flat_map(|change| row_keys(change).map(|(key, _)| key).collect::<Vec<_>>())
        .collect();
    if !same_region(before.region.as_ref(), after.region.as_ref()) {
        keys.insert(REGION_ROW.to_owned());
    }
    Ok(keys)
}

pub(crate) fn staged_rows(view: &DiffView) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = view
        .review_changes()
        .iter()
        .flat_map(|change| row_keys(change).collect::<Vec<_>>())
        .collect();
    if view.region.is_some() || view.draft_region.is_some() {
        rows.push((REGION_ROW.to_owned(), SettingPath::REGION.to_string()));
    }
    rows
}

/// Services, then Volumes, then Configs, each by name. A node removed and one recreated
/// under its name list removal first, then update, then create; the id only settles what
/// nothing else tells apart.
fn by_name(changes: &mut [NodeChange]) {
    let step = |lifecycle: ReviewLifecycleKind| match lifecycle {
        ReviewLifecycleKind::Delete => 0,
        ReviewLifecycleKind::Update => 1,
        ReviewLifecycleKind::Create => 2,
    };
    changes.sort_by(|a, b| {
        (a.node.node_type, &a.name, step(a.lifecycle), &a.node.id).cmp(&(
            b.node.node_type,
            &b.name,
            step(b.lifecycle),
            &b.node.id,
        ))
    });
}

/// What a review shows as the before side: Node Introductions, Applied State, the
/// submitted revision and Saved State, with each plain value sealed since shown
/// sealed. Only shown: tokens, effects and planning read Head and Saved State as
/// they are.
struct Before {
    introductions: SavedEnvironmentIntent,
    applied: SavedEnvironmentIntent,
    /// None when nothing submitted differs from Applied State.
    submitted: Option<SavedEnvironmentIntent>,
    saved: Option<SavedEnvironmentIntent>,
}

impl Before {
    fn of(
        tx: &mut dyn Tx,
        environment: &Environment,
        saved: Option<&Saved>,
        head: &Head,
    ) -> Result<Self, RpcError> {
        let mut since = sealed::SealedSince::new(&environment.summary.id, &environment.working);
        let mut introductions = introductions(tx, environment)?;
        since.hide(tx, &mut introductions)?;
        let mut hidden = |intent: &SavedEnvironmentIntent| {
            let mut intent = intent.clone();
            since.hide(tx, &mut intent).map(|()| intent)
        };
        Ok(Self {
            introductions,
            applied: hidden(&head.applied)?,
            submitted: (head.intent != head.applied)
                .then(|| hidden(&head.intent))
                .transpose()?,
            saved: saved.map(|saved| hidden(&saved.intent)).transpose()?,
        })
    }
}

/// `recorded` lists variables, as service id and key, shown changed in value even
/// where both sides read the same.
fn saved_comparison(
    environment: &Environment,
    baseline: &SavedEnvironmentIntent,
    recorded: &[(String, String)],
) -> Result<authored::Summary, RpcError> {
    authored::compare(baseline, &environment.working, recorded)
}

fn compare(
    environment: &Environment,
    saved: Option<&Saved>,
    head: &Head,
    deployed: &SavedEnvironmentIntent,
    before: &Before,
) -> Result<DiffView, RpcError> {
    let id = &environment.summary.id;
    let project = |token: &str, intent: &SavedEnvironmentIntent| projection(id, token, intent);
    let changes = project_environment_changes(ChangeSetInput {
        working: project("working", &environment.working),
        applied: project("applied", &before.applied),
        saved: before.saved.as_ref().map(|saved| project("saved", saved)),
        submitted: before
            .submitted
            .as_ref()
            .map(|submitted| project(&head.token, submitted)),
        node_introductions: project("introductions", &before.introductions),
    })
    .map_err(|_| error::corrupt("Environment document"))?;
    let intents = [&environment.working, &head.intent];
    let every = [
        &environment.working,
        &head.intent,
        &head.applied,
        saved
            .as_ref()
            .map_or(&environment.working, |saved| &saved.intent),
    ];
    let mut names = crate::config_item::names_in(&every);
    names.extend(environment.names());
    let lineage = |node: &ReviewNodeIdentity| {
        every.iter().find_map(|intent| match node.node_type {
            EnvironmentNodeType::Service => intent
                .services
                .iter()
                .find(|service| service.id == node.id)
                .map(|service| service.lineage_id.clone()),
            EnvironmentNodeType::Volume => intent
                .volumes
                .iter()
                .find(|volume| volume.resource_id == node.id)
                .map(|volume| volume.resource_lineage_id.clone()),
            EnvironmentNodeType::Config => intent
                .configs
                .iter()
                .find(|config| config.resource_id == node.id)
                .map(|config| config.resource_lineage_id.clone()),
        })
    };
    let name = |node: &ReviewNodeIdentity| {
        let services = intents
            .into_iter()
            .flat_map(|intent| &intent.services)
            .find(|service| service.id == node.id)
            .map(|service| service.slug.clone());
        services
            .or_else(|| volume_name(&intents, &node.id))
            .or_else(|| config_name(&intents, &node.id))
            .unwrap_or_default()
    };
    let region = (!same_region(
        head.intent.region.as_ref(),
        environment.working.region.as_ref(),
    ))
    .then(|| RegionChange {
        before: head.intent.region.clone(),
        after: environment.working.region.clone(),
    });
    let mut view = DiffView {
        environment: environment.summary.clone(),
        version: version::of(
            environment.summary.revision,
            saved.as_ref().map(|saved| saved.revision),
            &head.token,
        ),
        saved: saved.as_ref().map(|saved| saved.revision),
        published: saved.as_ref().is_some_and(|saved| {
            saved.intent == canonicalize_environment_intent(environment.working.clone())
        }),
        total_count: changes.total_count + usize::from(region.is_some()),
        region,
        draft_changes: Vec::new(),
        draft_count: 0,
        draft_region: None,
        saved_ran_nothing: false,
        effects: BTreeSet::new(),
        broken: Vec::new(),
        staged_by: Vec::new(),
        changes: changes
            .groups
            .into_iter()
            .map(|group| {
                let name = name(&group.node);
                let lineage =
                    lineage(&group.node).ok_or_else(|| error::corrupt("Environment document"))?;
                let settings: Vec<ServiceSettingChange> = group
                    .settings
                    .into_iter()
                    .map(|(mut row, place)| {
                        match group.node.node_type {
                            EnvironmentNodeType::Volume => {
                                row.row = place.at().map(|at| RowId::of(&lineage, at));
                                row.path = format!("volumes.{name}.{}", row.path);
                            }
                            EnvironmentNodeType::Config => {
                                row.row = place.at().map(|at| RowId::of(&lineage, at));
                                row.before = crate::config_item::shown_file(row.before, &names);
                                row.after = crate::config_item::shown_file(row.after, &names);
                                row.path = format!("configs.@{}.{}", group.node.id, row.path);
                            }
                            EnvironmentNodeType::Service => {
                                let lookup = Lookup {
                                    lineage_in: &every,
                                    named_in: &intents,
                                };
                                row = service_row((row, place), &name, &lineage, &lookup);
                            }
                        }
                        // `discard` takes exactly the paths that parse.
                        row.can_restore = SettingPath::parse(&row.path).is_ok();
                        row
                    })
                    .collect();
                let data =
                    data_effect(&group.node, group.lifecycle, deployed, &environment.working);
                let restarts =
                    restarts(&group.node, group.lifecycle, &environment.working, deployed)?;
                Ok(NodeChange {
                    node: group.node,
                    name,
                    row: RowId::node(&lineage),
                    lifecycle: group.lifecycle,
                    comparison: group.comparison,
                    settings,
                    data,
                    restarts,
                    public_domains: Vec::new(),
                })
            })
            .collect::<Result<_, RpcError>>()?,
    };
    sources(&mut view, &environment.working);
    renames(&mut view, &environment.working, &head.intent);
    Ok(view)
}

/// Each Service's Setting changes among `changes`, with the Service's node ID.
pub(crate) fn service_rows(
    changes: &mut [NodeChange],
) -> impl Iterator<Item = (&str, &mut ServiceSettingChange)> {
    changes
        .iter_mut()
        .filter(|change| change.node.node_type == EnvironmentNodeType::Service)
        .flat_map(|NodeChange { node, settings, .. }| {
            let id = node.id.as_str();
            settings.iter_mut().map(move |row| (id, row))
        })
}

/// What the destructive review gates.
#[derive(Clone, Copy)]
pub(crate) enum Shipping<'a> {
    /// Deploying these Services of Working State, none deploying all of it, with
    /// the new upload the Deploy brings, if any.
    Deploy {
        services: &'a [ployz_core::ServiceName],
        upload: Option<&'a ployz_core::UploadDigest>,
    },
    /// Publishing Working State without deploying it.
    Publish,
}

impl Shipping<'_> {
    /// When this deletes what a refusal to delete data names: a deploy deletes it, a
    /// publish leaves the deletion to the next deploy.
    const fn deletes(self) -> crate::removal::Deletes {
        match self {
            Self::Deploy { .. } => crate::removal::Deletes::Now,
            Self::Publish => crate::removal::Deletes::NextDeploy,
        }
    }
}

/// The Volume data shipping `target` would delete, each accepted by name in
/// `accepted` under the reviewed `version`, or covered by `consent` saved with it.
/// A full Deploy removes what Applied State holds, or a Deployment in flight puts in
/// place, and `target` dropped; publishing puts that removal in Saved State for the
/// next Deploy, so it is reviewed then too, and the reviewed losses are saved as
/// that Deploy's consent.
///
/// # Errors
/// `confirmation_required` until every loss is accepted; `unavailable` when the
/// Servers weren't asked what they hold.
pub(crate) fn destructive(
    tx: &mut dyn Tx,
    who: &Actor,
    review: &Review,
    (target, namespace, shipping): (
        &SavedEnvironmentIntent,
        &ployz_core::Namespace,
        Shipping<'_>,
    ),
    (version, accepted, consent): (Option<&str>, &[crate::id::VolumeName], &[crate::VolumeLoss]),
    observed: Option<&crate::VolumeObservation>,
) -> Result<Vec<crate::VolumeLoss>, RpcError> {
    // A Save reviews what Saved State holds pending even when it saves nothing
    // new, so it can record or renew the consent the next Deploy reads.
    let reviews = match shipping {
        Shipping::Publish => true,
        Shipping::Deploy { services, .. } => {
            services.is_empty()
                || review
                    .saved
                    .as_ref()
                    .is_none_or(|saved| saved.intent != *target)
        }
    };
    let removed = match reviews {
        true => {
            crate::deployment::loss::removed(&approval::deployed(&review.head), target, namespace)?
        }
        false => Vec::new(),
    };
    crate::removal::review(
        tx,
        who,
        &review.view.environment.id,
        (&review.view.version, version, shipping.deletes()),
        removed,
        observed,
        (accepted, consent),
    )
}

const DIFF: &str = "diff";
const VOLUME_LOSS: &str = "volume_loss";

/// What a conflict over a stale review version hands back: the fresh review's
/// version (`details.diff`), and from [`with_loss`] what it deletes
/// (`details.volume_loss`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stale {
    pub version: Option<String>,
    /// Empty when the fresh review deletes nothing, or the conflict didn't say.
    pub loss: Confirmation,
}

impl Stale {
    /// The conflict saying `message`, handing back `fresh`.
    pub(crate) fn refuse(message: &str, fresh: &DiffView) -> RpcError {
        error::conflict(message, json!({ DIFF: fresh }))
    }

    /// What `details` carry of a stale review.
    #[must_use]
    pub fn of(details: &serde_json::Value) -> Self {
        Self {
            version: details
                .get(DIFF)
                .and_then(|diff| diff.get("version"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            loss: details
                .get(VOLUME_LOSS)
                .map(Confirmation::of)
                .unwrap_or_default(),
        }
    }

    /// `details` with the fresh review cut to its version: a retry needs only that.
    pub fn keep_version(details: &mut serde_json::Value) {
        if let Some(diff) = details.get_mut(DIFF)
            && let Some(version) = diff.get("version").cloned()
        {
            *diff = json!({ "version": version });
        }
    }
}

/// Add to `stale`, the conflict for a stale version, what the fresh review deletes:
/// `probe` is [`destructive`] run at no version and with nothing accepted. When it
/// asks to confirm a loss, its version, Volumes and names to accept go in
/// `details.volume_loss`, so one retry with both goes through. Anything else it
/// says leaves the conflict as it was.
pub(crate) fn with_loss(
    mut stale: RpcError,
    probe: Result<Vec<crate::VolumeLoss>, RpcError>,
) -> RpcError {
    if let Err(asked) = probe
        && asked.code == ployz_core::RpcErrorCode::ConfirmationRequired
        && let Some(details) = stale.details.as_object_mut()
    {
        details.insert(
            VOLUME_LOSS.to_owned(),
            json!({
                "version": asked.details.get("version"),
                "volumes": asked.details.get("volumes"),
                "accept": asked.details.get("accept"),
            }),
        );
    }
    stale
}

/// The losses saved with `saved` as consent for its next Deploy.
pub(crate) fn consent(saved: Option<&Saved>) -> &[crate::VolumeLoss] {
    saved.map_or(&[], |saved| saved.accepted.as_slice())
}

pub(crate) fn public_domains(changes: &mut [NodeChange], working: &SavedEnvironmentIntent) {
    for change in changes {
        if change.node.node_type != EnvironmentNodeType::Service {
            continue;
        }
        let gated = (working.services.iter())
            .find(|service| service.id == change.node.id)
            .is_some_and(|service| {
                service
                    .config
                    .routes
                    .iter()
                    .any(|route| route.login.is_some())
                    || (service.config.managed_hostnames.iter())
                        .any(|managed| managed.login.is_some())
            });
        let edits: Vec<crate::DomainChange> = (change.settings.iter())
            .filter_map(crate::DomainChange::of)
            .flatten()
            .collect();
        let required = |domain: &str| {
            edits.iter().any(|login| {
                login.domain == domain && matches!(login.edit, crate::DomainEdit::LoginRequired(_))
            })
        };
        change.public_domains = (edits.iter())
            .filter(|edit| match edit.edit {
                crate::DomainEdit::Added { .. } => gated && !required(&edit.domain),
                crate::DomainEdit::LoginRemoved => true,
                crate::DomainEdit::Removed
                | crate::DomainEdit::Repointed { .. }
                | crate::DomainEdit::LoginRequired(_)
                | crate::DomainEdit::LoginChanged(_) => false,
            })
            .map(|edit| edit.domain.clone())
            .collect();
    }
}

/// Core compares a new Service with its introduction, which holds the source it was
/// added with, so its create gets [`introduced_source`]. One changed since already has
/// its row.
fn sources(view: &mut DiffView, working: &SavedEnvironmentIntent) {
    for change in &mut view.changes {
        if change.lifecycle != ReviewLifecycleKind::Create
            || change.node.node_type != EnvironmentNodeType::Service
        {
            continue;
        }
        let Some(service) = working
            .services
            .iter()
            .find(|service| service.id == change.node.id)
        else {
            continue;
        };
        let rows: Vec<_> = introduced_source(working, service)
            .into_iter()
            .filter(|row| !change.settings.iter().any(|shown| shown.row == row.row))
            .collect();
        view.total_count += rows.len();
        change.settings.splice(0..0, rows);
    }
}

/// What a Service named `slug` shows of `source` as it is created: what it runs, as
/// `set` names it: `web.image`, or `web.repository` and `web.branch`.
#[must_use]
pub fn introduced_source(
    working: &SavedEnvironmentIntent,
    service: &SavedServiceIntent,
) -> Vec<ServiceSettingChange> {
    let (slug, lineage) = (&service.slug, &service.lineage_id);
    let parts = match &service.config.source {
        ServiceSource::ImageFrom { lineage_id, .. } => vec![(
            ServiceSetting::ImageFrom,
            Setting::Source,
            crate::settings::image_from_name(working, lineage_id),
        )],
        ServiceSource::Image { image, .. } => {
            vec![(ServiceSetting::Image, Setting::Source, json!(image))]
        }
        ServiceSource::Git {
            repository, branch, ..
        } => {
            let mut parts = vec![(
                ServiceSetting::Git(GitSetting::Repository),
                Setting::Source,
                json!(repository),
            )];
            if let Some(name) = crate::git::branch_name(branch) {
                parts.push((
                    ServiceSetting::Git(GitSetting::Branch),
                    Setting::Branch,
                    json!(name),
                ));
            }
            parts
        }
        ServiceSource::Empty { .. } => Vec::new(),
    };
    parts
        .into_iter()
        .map(|(setting, at, after)| ServiceSettingChange {
            path: format!("{slug}.{}", setting.name()),
            kind: ChangeKind::Add,
            before: serde_json::Value::Null,
            after,
            // Discarding the Service takes it; alone it has nothing to go back to.
            can_restore: false,
            row: Some(RowId::of(lineage, At::Setting(at))),
            config_name: None,
            hostnames: None,
        })
        .collect()
}

/// Core compares Settings only, so a Service renamed since Head gets its name row
/// here: a rename changes nothing else, yet only a Deploy ships it.
fn renames(view: &mut DiffView, working: &SavedEnvironmentIntent, head: &SavedEnvironmentIntent) {
    for service in &working.services {
        let Some(before) = head
            .services
            .iter()
            .find(|deployed| deployed.id == service.id && deployed.slug != service.slug)
        else {
            continue;
        };
        let row = ServiceSettingChange {
            path: format!("{}.name", service.slug),
            kind: ChangeKind::Update,
            before: json!(before.slug),
            after: json!(service.slug),
            // Renaming it back undoes it: `discard` takes no name path.
            can_restore: false,
            row: None,
            config_name: None,
            hostnames: None,
        };
        view.total_count += 1;
        match view
            .changes
            .iter_mut()
            .find(|change| change.node.id == service.id)
        {
            Some(change) => change.settings.insert(0, row),
            None => view.changes.push(NodeChange {
                node: ReviewNodeIdentity {
                    node_type: EnvironmentNodeType::Service,
                    id: service.id.clone(),
                },
                name: service.slug.clone(),
                row: RowId::node(&service.lineage_id),
                lifecycle: ReviewLifecycleKind::Update,
                comparison: Some(ReviewComparisonRole::Head),
                settings: vec![row],
                data: None,
                restarts: Vec::new(),
                public_domains: Vec::new(),
            }),
        }
    }
}

/// The name of Volume `id` in Working State or Head.
/// Where a Service row's Volume or Config is looked for.
pub(super) struct Lookup<'a> {
    /// The intents a mount's Volume or Config lineage is found in.
    pub(super) lineage_in: &'a [&'a SavedEnvironmentIntent],
    /// The intents that name a mounted Volume or Config.
    pub(super) named_in: &'a [&'a SavedEnvironmentIntent; 2],
}

/// A row of Service `name` as core made it, as the Store lists it: its Sync row,
/// the path people address it by, and its values as `get` shows them. Whether Discard
/// takes it is for the caller to say.
pub(super) fn service_row(
    (mut row, place): (ServiceSettingChange, Place),
    name: &str,
    lineage: &str,
    lookup: &Lookup<'_>,
) -> ServiceSettingChange {
    if !matches!(place, Place::Mount { .. } | Place::ConfigMount { .. }) {
        row.before = public_setting(&row.path, place.at().as_ref(), row.before);
        row.after = public_setting(&row.path, place.at().as_ref(), row.after);
    }
    let (at, path) = match &place {
        Place::Mount { volume_resource_id } => {
            row.before = row.before.get("mountPath").cloned().unwrap_or_default();
            row.after = row.after.get("mountPath").cloned().unwrap_or_default();
            let at = lookup
                .lineage_in
                .iter()
                .flat_map(|intent| &intent.volumes)
                .find(|volume| volume.resource_id == *volume_resource_id)
                .map(|volume| At::Mount(volume.resource_lineage_id.clone()));
            let volume = volume_name(lookup.named_in, volume_resource_id).unwrap_or_default();
            (at, format!("mounts.{volume}"))
        }
        Place::ConfigMount { config_resource_id } => {
            row.before = row.before.get("mountDir").cloned().unwrap_or_default();
            row.after = row.after.get("mountDir").cloned().unwrap_or_default();
            row.config_name = config_name(lookup.named_in, config_resource_id)
                .and_then(|name| ployz_core::ConfigName::parse(&name).ok());
            let at = lookup
                .lineage_in
                .iter()
                .flat_map(|intent| &intent.configs)
                .find(|config| config.resource_id == *config_resource_id)
                .map(|config| At::ConfigMount(config.resource_lineage_id.clone()));
            (at, format!("configs.@{config_resource_id}"))
        }
        Place::Setting(setting) => (
            place.at(),
            ServiceSetting::of(*setting)
                .map_or(setting.path(), ServiceSetting::name)
                .to_owned(),
        ),
        Place::Name | Place::Storage | Place::File(_) | Place::Route(_) | Place::Variable(_) => {
            (place.at(), place.path())
        }
    };
    row.path = format!("{name}.{path}");
    row.row = at.map(|at| RowId::of(lineage, at));
    row
}

fn volume_name(intents: &[&SavedEnvironmentIntent; 2], id: &str) -> Option<String> {
    intents
        .iter()
        .flat_map(|intent| &intent.volumes)
        .find(|volume| volume.resource_id == id)
        .map(|volume| volume.name.clone())
}

fn config_name(intents: &[&SavedEnvironmentIntent; 2], id: &str) -> Option<String> {
    intents
        .iter()
        .flat_map(|intent| &intent.configs)
        .find(|config| config.resource_id == id)
        .map(|config| config.name.to_string())
}

/// A Volume `deployed` holds, removed, deletes data; a Service removed, or one of
/// its mounts dropped, keeps a Volume `working` still holds.
fn data_effect(
    node: &ReviewNodeIdentity,
    lifecycle: ReviewLifecycleKind,
    deployed: &SavedEnvironmentIntent,
    working: &SavedEnvironmentIntent,
) -> Option<DataEffect> {
    match node.node_type {
        EnvironmentNodeType::Volume => (lifecycle == ReviewLifecycleKind::Delete
            && deployed
                .volumes
                .iter()
                .any(|volume| volume.resource_id == node.id))
        .then_some(DataEffect::Deleted),
        EnvironmentNodeType::Service => approval::detached(deployed, working, &node.id)
            .next()
            .map(|_| DataEffect::Kept),
        EnvironmentNodeType::Config => None,
    }
}

/// The Services of `working` that mount Config `node`, updated, and already run in
/// `deployed`.
fn restarts(
    node: &ReviewNodeIdentity,
    lifecycle: ReviewLifecycleKind,
    working: &SavedEnvironmentIntent,
    deployed: &SavedEnvironmentIntent,
) -> Result<Vec<ployz_core::ServiceName>, RpcError> {
    if node.node_type != EnvironmentNodeType::Config || lifecycle != ReviewLifecycleKind::Update {
        return Ok(Vec::new());
    }
    working
        .services
        .iter()
        .filter(|service| {
            service
                .config_attachments
                .iter()
                .any(|mount| mount.config_resource_id == node.id)
                && deployed.services.iter().any(|old| old.id == service.id)
        })
        .map(crate::scope::service_name)
        .collect()
}

/// Refuse unless `version` still names this review; the refusal carries the fresh
/// one. A version a destructive review handed back names this review, then what it
/// deletes (see `crate::removal::review`). No version is refused only while the
/// draft includes a pull request: whether it merged must have been reviewed.
pub(crate) fn check(review: &Review, version: Option<&str>) -> Result<(), RpcError> {
    match version {
        Some(given) if !version::names(&review.view.version, given) => Err(Stale::refuse(
            "The Environment changed after this review. Review the latest changes and try again",
            &review.view,
        )),
        Some(_) | None => Ok(()),
    }
}

/// Publish `intent` as the next Saved revision, or keep the latest when it already
/// holds the same document. Returns the revision Saved State is now at, and whether
/// this created it.
pub(crate) fn publish(
    tx: &mut dyn Tx,
    who: &Actor,
    environment: &EnvironmentId,
    intent: SavedEnvironmentIntent,
    latest: Option<&Saved>,
    (message, accepted): (Option<&str>, &[crate::VolumeLoss]),
) -> Result<(Revision, bool), RpcError> {
    let intent = canonicalize_environment_intent(intent);
    crate::variables::refuse_awaiting(&intent)?;
    crate::volume::check_storage(
        tx,
        environment,
        &intent.volumes,
        crate::volume::StorageRule::Replay,
    )?;
    if let Some(latest) = latest
        && latest.intent == intent
    {
        return Ok((latest.revision, false));
    }
    let revision = Revision(latest.map_or(0, |latest| latest.revision.0) + 1);
    let changed = latest.map_or_else(Vec::new, |latest| value_changes(&latest.intent, &intent));
    saved::insert(
        tx,
        who,
        environment,
        &saved::Insert {
            revision,
            intent: &intent,
            message,
            accepted,
            changed: &changed,
        },
    )?;
    crate::seal_scrub::write::after_saved_write(tx, environment, &intent)?;
    Ok((revision, true))
}

/// The `[service_id, variable_id]` of each variable whose value `saved` changed from
/// `previous`, found as [`crate::seal_scrub::history::Scrub`] finds it: by ID, or else by key.
fn value_changes(
    previous: &SavedEnvironmentIntent,
    saved: &SavedEnvironmentIntent,
) -> Vec<(String, String)> {
    let mut changed = Vec::new();
    for service in &saved.services {
        let Some(was) = previous.services.iter().find(|was| was.id == service.id) else {
            continue;
        };
        for variable in &service.variables {
            let before = was.variable_like(&variable.id, &variable.key);
            if before.is_some_and(|before| {
                !before.value.holds_same(&variable.value)
                    || before.value.stored_fingerprint() != variable.value.stored_fingerprint()
            }) {
                changed.push((service.id.clone(), variable.id.clone()));
            }
        }
    }
    changed
}

/// Replace the consent saved with `revision`, which an unchanged Save renews.
pub(crate) fn reconsent(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    revision: Revision,
    accepted: &[crate::VolumeLoss],
) -> Result<(), RpcError> {
    saved::set_accepted_losses(tx, environment, revision, accepted)
}

/// Every node as first created in this Environment, as one document.
pub(crate) fn introductions(
    tx: &mut dyn Tx,
    environment: &Environment,
) -> Result<SavedEnvironmentIntent, RpcError> {
    let rows = tx.query(
        "SELECT node, node_type FROM config_node_introduction WHERE environment_id = ?1",
        &[environment.summary.id.as_str().into()],
    )?;
    crate::scope::nodes(&rows, &environment.working, "Node Introduction")
}

fn projection(
    environment: &EnvironmentId,
    token: &str,
    intent: &SavedEnvironmentIntent,
) -> ReviewStateProjection {
    ReviewStateProjection {
        token: token.to_owned(),
        nodes: compile_environment_intent(environment.as_str(), intent.clone())
            .node_snapshots
            .into_iter()
            .map(|node| ReviewNodeProjection {
                node: ReviewNodeIdentity {
                    node_type: node.snapshot.0.node_type(),
                    id: node.node_id,
                },
                config: Some(serde_json::to_value(&node.snapshot.0).expect("configs are JSON")),
            })
            .collect(),
    }
}
