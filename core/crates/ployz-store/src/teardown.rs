//! What outlives creation: listing Projects and a Project's Environments,
//! choosing its Default Environment, and forgetting an Organization's
//! configuration. Removing an Environment or a Project is [`crate::removal`].

use ployz_core::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::Actor;
use crate::deployment::{self, DeploymentSummary};
use crate::error;
use crate::followup::FollowUp;
use crate::id::{
    DeploymentId, EnvironmentId, EnvironmentName, OrganizationId, ProjectId, ProjectName,
    VolumeName,
};
use crate::project::ProjectSummary;
use crate::scope::{self, EnvironmentRef};
use crate::storage::Tx;
use crate::storage::tables::{CLUSTER_TABLES, ORGANIZATION_TABLES};

/// List a Project's Environments.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentsQuery {
    /// The Project; omitted means the Organization's only Project.
    #[serde(default)]
    pub project: Option<ProjectName>,
}

/// A Project's Environments, by name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct EnvironmentsView {
    pub project: ProjectSummary,
    pub environments: Vec<EnvironmentListing>,
}

/// The Environment whose settings a write changed, and its Project's Environments after it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct EnvironmentAsksView {
    pub environment: EnvironmentId,
    #[serde(flatten)]
    #[ts(flatten)]
    pub view: EnvironmentsView,
}

/// One Environment as `env ls` shows it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct EnvironmentListing {
    pub id: EnvironmentId,
    pub name: EnvironmentName,
    /// Whether it is the Project's Default Environment.
    pub default: bool,
    /// The Environment it was copied from, as it was called then: a label only.
    pub copied_from: Option<EnvironmentName>,
    /// Its removal from the Servers: asked and waiting for the sweep, or its
    /// latest Deployment when that removes it. None when neither.
    pub removal: Option<EnvironmentRemoval>,
    /// The pull request it previews, when it is a PR Environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pull_request: Option<crate::PullRequestRef>,
    /// Whether it is a PR Environment whose pull request merged.
    pub merged: bool,
    /// What an agent's deploys into it ask a person first.
    pub asks: EnvironmentAsks,
}

/// Whether a setting asks a person first or lets the write run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AskOrAllow {
    #[default]
    Ask,
    Allow,
}

impl AskOrAllow {
    /// The name it is stored and sent as.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }

    fn parse(stored: Option<&str>) -> Result<Option<Self>, RpcError> {
        match stored {
            None => Ok(None),
            Some("ask") => Ok(Some(Self::Ask)),
            Some("allow") => Ok(Some(Self::Allow)),
            Some(_) => Err(error::corrupt("Environment")),
        }
    }
}

/// An Environment's settings for agents: whether Cloud asks a person before an agent's
/// deploy, and before a deploy that destroys something. They apply only to agents; a
/// person's own deploys never ask. One left unset follows the Organization's.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct EnvironmentAsks {
    pub agent_deploys: Option<AskOrAllow>,
    pub destructive_deploys: Option<AskOrAllow>,
}

/// What a write sets an Environment's setting to: its own answer, or the Organization's.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum AskSetting {
    Ask,
    Allow,
    Organization,
}

impl AskSetting {
    const fn stored(self) -> Option<&'static str> {
        match self {
            Self::Ask => Some(AskOrAllow::Ask.as_str()),
            Self::Allow => Some(AskOrAllow::Allow.as_str()),
            Self::Organization => None,
        }
    }
}

/// Where an Environment's removal from the Servers stands.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnvironmentRemoval {
    /// Asked, and waiting for the sweep to start the Deployment that removes it.
    Pending {
        because: RemovedBecause,
        /// When it was asked, in Unix seconds.
        #[ts(type = "number")]
        since: i64,
    },
    /// The Deployment that removes it, running or ended.
    Deployment(Box<DeploymentSummary>),
}

/// Why an Environment is being removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RemovedBecause {
    /// Someone removed it, or its Project.
    Removed,
    /// Its pull request closed.
    PullRequest,
    /// It went unused for too long.
    Idle,
    /// It synced into its Parent and wasn't kept.
    Synced,
    /// It was a preview whose Server left, so its pull request got a new one on another.
    Moved,
}

/// Make an Environment its Project's Default Environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetDefaultEnvironment {
    pub environment: EnvironmentRef,
}

/// Change an Environment's settings for agents. A setting left out keeps its value;
/// `organization` makes it follow the Organization's again.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetEnvironmentAsks {
    #[serde(default)]
    pub environment: EnvironmentRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_deploys: Option<AskSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub destructive_deploys: Option<AskSetting>,
}

/// List the Organization's Projects.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ProjectsQuery {}

/// The Organization's Projects, by name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ProjectsView {
    pub projects: Vec<ProjectListing>,
}

/// One Project as `project ls` shows it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ProjectListing {
    pub id: ProjectId,
    pub name: ProjectName,
    pub default_environment: EnvironmentName,
    /// Its Environments, by name.
    pub environments: Vec<EnvironmentName>,
    /// When it was created, in seconds since the Unix epoch; unknown for a Project from before
    /// the Store kept it that never saved or deployed.
    #[ts(type = "number | null")]
    pub created_at: Option<i64>,
    /// Its newest Save, Deployment or creation, in seconds since the Unix epoch.
    #[ts(type = "number | null")]
    pub active_at: Option<i64>,
}

/// The Organization whose configuration the Store forgot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct OrganizationRemoved {
    pub organization: OrganizationId,
}

pub(crate) fn environments(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &EnvironmentsQuery,
) -> Result<EnvironmentsView, RpcError> {
    let project = scope::project(tx, who, query.project.as_ref())?;
    if crate::removal::trashed(tx, crate::removal::Target::Project(project.id.clone()))? {
        return Err(error::not_found(
            format!("Project {} is in Trash", project.name),
            json!({}),
        ));
    }
    let rows = tx.query(
        &format!(
            "SELECT id, name, copied_from, agent_deploys, destructive_deploys \
             FROM config_environment WHERE project_id = ?1 AND {} ORDER BY name",
            crate::removal::mark::untrashed("environment_id", "config_environment.id")
        ),
        &[project.id.as_str().into()],
    )?;
    let mut environments = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.parse::<EnvironmentId>(0, "Environment")?;
        let copied_from = row.parse_optional::<EnvironmentName>(2, "Environment")?;
        let pull_request = crate::pr_environment::of(tx, &id)?;
        environments.push(EnvironmentListing {
            default: id == project.default_environment,
            name: row.parse::<EnvironmentName>(1, "Environment")?,
            copied_from,
            removal: crate::removal::listed(tx, &id)?,
            merged: merged(tx, who, pull_request.as_ref())?,
            pull_request,
            asks: EnvironmentAsks {
                agent_deploys: AskOrAllow::parse(row.optional_text(3)?)?,
                destructive_deploys: AskOrAllow::parse(row.optional_text(4)?)?,
            },
            id,
        });
    }
    Ok(EnvironmentsView {
        project: ProjectSummary {
            id: project.id,
            name: project.name,
        },
        environments,
    })
}

/// Whether `pull_request`, a PR Environment's, merged.
fn merged(
    tx: &mut dyn Tx,
    who: &Actor,
    pull_request: Option<&crate::PullRequestRef>,
) -> Result<bool, RpcError> {
    let Some(pull_request) = pull_request else {
        return Ok(false);
    };
    Ok(
        crate::pull_request::facts(tx, who, pull_request.repository_id, pull_request.number)?
            .is_some_and(|facts| facts.merge_commit.is_some()),
    )
}

pub(crate) fn set_default(
    tx: &mut dyn Tx,
    who: &Actor,
    set: &SetDefaultEnvironment,
) -> Result<EnvironmentsView, RpcError> {
    // Its Project before it, as every writer of both takes them.
    let found = scope::environment(tx, who, &set.environment)?;
    let project = scope::lock_project_of(tx, &found.summary.id)?;
    let environment = scope::lock(tx, who, &set.environment)?;
    crate::removal::marked(tx, &environment)?;
    let Some(project) = project else {
        return Err(error::corrupt("Environment's Project"));
    };
    crate::storage::ranked::take(crate::storage::ranked::Lock::project(&project));
    tx.execute(
        "UPDATE config_project SET default_environment_id = ?1 WHERE id = ?2",
        &[
            environment.summary.id.as_str().into(),
            project.as_str().into(),
        ],
    )?;
    environments(
        tx,
        who,
        &EnvironmentsQuery {
            project: Some(environment.summary.project),
        },
    )
}

pub(crate) fn set_asks(
    tx: &mut dyn Tx,
    who: &Actor,
    set: &SetEnvironmentAsks,
) -> Result<EnvironmentAsksView, RpcError> {
    let environment = scope::lock(tx, who, &set.environment)?;
    let summary = &environment.summary;
    for (column, setting) in [
        ("agent_deploys", set.agent_deploys),
        ("destructive_deploys", set.destructive_deploys),
    ] {
        let Some(setting) = setting else { continue };
        crate::storage::ranked::take(crate::storage::ranked::Lock::environment(&summary.id));
        tx.execute(
            &format!("UPDATE config_environment SET {column} = ?1 WHERE id = ?2"),
            &[setting.stored().into(), summary.id.as_str().into()],
        )?;
    }
    let view = environments(
        tx,
        who,
        &EnvironmentsQuery {
            project: Some(environment.summary.project),
        },
    )?;
    Ok(EnvironmentAsksView {
        environment: environment.summary.id,
        view,
    })
}

pub(crate) fn projects(tx: &mut dyn Tx, who: &Actor) -> Result<ProjectsView, RpcError> {
    let rows = tx.query(
        &format!(
            "SELECT p.id, p.name, d.name, e.name, p.created_at, \
             (SELECT MAX(s.saved_at) FROM config_saved s \
              JOIN config_environment x ON x.id = s.environment_id WHERE x.project_id = p.id), \
             (SELECT MAX(r.admitted) FROM config_deployment r \
              JOIN config_environment x ON x.id = r.environment_id WHERE x.project_id = p.id) \
             FROM config_project p \
             JOIN config_environment d ON d.id = p.default_environment_id \
             JOIN config_environment e ON e.project_id = p.id \
             WHERE p.organization_id = ?1 AND {} AND {} ORDER BY p.name, e.name",
            crate::removal::mark::untrashed("project_id", "p.id"),
            crate::removal::mark::untrashed("environment_id", "e.id")
        ),
        &[who.organization.as_str().into()],
    )?;
    let mut projects: Vec<ProjectListing> = Vec::new();
    for row in rows {
        let id = row.parse::<ProjectId>(0, "Project")?;
        let environment = row.parse::<EnvironmentName>(3, "Project")?;
        match projects.last_mut() {
            Some(project) if project.id == id => project.environments.push(environment),
            _ => {
                let created_at = row.optional_int(4)?;
                projects.push(ProjectListing {
                    id,
                    name: row.parse::<ProjectName>(1, "Project")?,
                    default_environment: row.parse::<EnvironmentName>(2, "Project")?,
                    environments: vec![environment],
                    created_at,
                    active_at: [created_at, row.optional_int(5)?, row.optional_int(6)?]
                        .into_iter()
                        .flatten()
                        .max(),
                })
            }
        }
    }
    Ok(ProjectsView { projects })
}

pub(crate) fn remove_organization(
    tx: &mut dyn Tx,
    who: &Actor,
) -> Result<OrganizationRemoved, RpcError> {
    no_projects(tx, who)?;
    // Pull request rows one at a time, in key order, as every writer locks them.
    let pull_requests = tx.query(
        "SELECT repository_id, number FROM config_pull_request \
         WHERE organization_id = ?1 ORDER BY repository_id, number",
        &[who.organization.as_str().into()],
    )?;
    for row in pull_requests {
        let (repository_id, number) = (
            row.number(0, "pull request")?,
            row.number(1, "pull request")?,
        );
        crate::storage::ranked::take(crate::storage::ranked::Lock::pull_request(
            who.organization.as_str(),
            repository_id,
            number,
        ));
        tx.execute(
            "DELETE FROM config_pull_request \
             WHERE organization_id = ?1 AND repository_id = ?2 AND number = ?3",
            &[
                who.organization.as_str().into(),
                repository_id.into(),
                number.into(),
            ],
        )?;
    }
    let trashed = tx
        .query(
            "SELECT id FROM config_project WHERE organization_id = ?1 ORDER BY id",
            &[who.organization.as_str().into()],
        )?
        .iter()
        .map(|row| row.parse::<ProjectId>(0, "Project"))
        .collect::<Result<Vec<_>, RpcError>>()?;
    for project in &trashed {
        scope::lock_project(tx, project)?;
    }
    no_projects(tx, who)?;
    let mut members = Vec::new();
    for project in &trashed {
        crate::pull_request::preview::lock_project_plans(tx, project)?;
        members.extend(
            scope::members(tx, project)?
                .into_iter()
                .map(|member| member.id),
        );
    }
    scope::lock_all(tx, members)?;
    for project in &trashed {
        crate::removal::mark::finish_members(tx, project)?;
        crate::storage::ranked::take(crate::storage::ranked::Lock::project(project));
        tx.execute(
            "DELETE FROM config_project WHERE id = ?1",
            &[project.as_str().into()],
        )?;
    }
    for table in ORGANIZATION_TABLES
        .into_iter()
        .filter(|table| *table != "config_pull_request")
    {
        tx.execute(
            &format!("DELETE FROM {table} WHERE organization_id = ?1"),
            &[who.organization.as_str().into()],
        )?;
    }
    Ok(OrganizationRemoved {
        organization: who.organization.clone(),
    })
}

fn no_projects(tx: &mut dyn Tx, who: &Actor) -> Result<(), RpcError> {
    let projects = projects(tx, who)?.projects;
    let Some(first) = projects.first() else {
        return Ok(());
    };
    let names: Vec<_> = projects
        .iter()
        .map(|project| project.name.to_string())
        .collect();
    Err(error::conflict(
        format!(
            "This Organization still has Projects ({}). Remove them first",
            names.join(", ")
        ),
        FollowUp::Remove {
            project: first.name.clone(),
            environment: None,
        }
        .within(json!({ "projects": names })),
    ))
}

/// A Volume Applied State holds: a Deploy put it on the Servers, so they may hold
/// its data.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
pub struct AppliedVolume {
    pub project: ProjectName,
    pub environment: EnvironmentName,
    pub volume: VolumeName,
}

/// Every Volume Applied State holds in `who`'s Organization, sorted: exactly what
/// [`forget_cluster`] lets go of.
pub(crate) fn applied_volumes(
    tx: &mut dyn Tx,
    who: &Actor,
) -> Result<Vec<AppliedVolume>, RpcError> {
    let rows = tx.query(
        "SELECT p.name, e.name, a.node FROM config_applied a \
         JOIN config_environment e ON e.id = a.environment_id \
         JOIN config_project p ON p.id = e.project_id \
         WHERE a.organization_id = ?1 AND a.node_type = 'volume'",
        &[who.organization.as_str().into()],
    )?;
    let mut volumes = rows
        .iter()
        .map(|row| {
            let node: ployz_core::config::SavedVolumeIntent = row.json(2, "Applied Volume")?;
            Ok(AppliedVolume {
                project: row.parse(0, "Applied Volume")?,
                environment: row.parse(1, "Applied Volume")?,
                volume: VolumeName::try_from(node.name)
                    .map_err(|_| error::corrupt("Applied Volume"))?,
            })
        })
        .collect::<Result<Vec<_>, RpcError>>()?;
    volumes.sort();
    Ok(volumes)
}

/// Forget what `who`'s Organization's Servers held once its Cluster is gone (see
/// [`crate::SystemEvent::ClusterForgotten`]): cancel every Deployment that might still
/// run, and let go of Applied State, each Environment's Namespace and its Volumes'
/// fixed storage and births. Returns the cancelled Deployments.
pub(crate) fn forget_cluster(tx: &mut dyn Tx, who: &Actor) -> Result<Vec<DeploymentId>, RpcError> {
    let organization = who.organization.as_str();
    let environments = tx
        .query(
            "SELECT id FROM config_environment WHERE organization_id = ?1",
            &[organization.into()],
        )?
        .iter()
        .map(|row| row.parse::<EnvironmentId>(0, "Environment"))
        .collect::<Result<Vec<_>, RpcError>>()?;
    // Every Deployment write locks its Environment; so does this, against a concurrent admission.
    scope::lock_all(tx, environments.clone())?;
    let cancelled = deployment::cancel_in_flight(tx, who)?;
    for table in CLUSTER_TABLES {
        tx.execute(
            &format!("DELETE FROM {table} WHERE organization_id = ?1"),
            &[organization.into()],
        )?;
    }
    let now = crate::storage::now();
    for environment in &environments {
        crate::storage::ranked::take(crate::storage::ranked::Lock::environment(environment));
        tx.execute(
            "UPDATE config_environment SET cluster_forgotten_at = ?2 WHERE id = ?1",
            &[environment.as_str().into(), now.into()],
        )?;
    }
    tx.execute(
        "INSERT INTO config_volume_forgotten_birth (environment_id, volume_id, birth) \
         SELECT environment_id, volume_id, birth FROM config_volume_birth WHERE environment_id IN \
         (SELECT id FROM config_environment WHERE organization_id = ?1) \
         ON CONFLICT DO NOTHING",
        &[organization.into()],
    )?;
    for table in [
        "config_volume_storage",
        "config_volume_birth",
        "config_volume_first_copy",
    ] {
        tx.execute(
            &format!(
                "DELETE FROM {table} WHERE environment_id IN \
                 (SELECT id FROM config_environment WHERE organization_id = ?1)"
            ),
            &[organization.into()],
        )?;
    }
    Ok(cancelled)
}
