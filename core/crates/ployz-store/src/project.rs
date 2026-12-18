use ployz_core::config::SavedEnvironmentIntent;
use ployz_core::{Region, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use crate::Actor;
use crate::error;
use crate::id::{EnvironmentId, EnvironmentName, ProjectId, ProjectName, Revision};
use crate::scope::{self, EnvironmentSummary, Project};
use crate::storage::Tx;
use crate::storage::json_text;
use crate::trusted::Trusted;

/// The Default Environment every new Project starts with.
const DEFAULT_ENVIRONMENT: &str = "production";

/// Create a Project with its Default Environment, `production`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CreateProject {
    /// Minted by the caller: sending the same command again with it returns the first
    /// result.
    pub id: ProjectId,
    /// Its name, unique in the Organization.
    pub name: ProjectName,
    /// The ID of its Default Environment, created with it.
    pub default_environment: EnvironmentId,
    /// The region its Default Environment's Services run in until it says otherwise: what
    /// [`CreateEnvironment::region`] says. Omitted means default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<String>", optional)]
    pub region: Option<Region>,
}

/// The new Project and its Default Environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ProjectCreated {
    pub project: ProjectSummary,
    pub environment: EnvironmentSummary,
}

/// A Project as results name it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ProjectSummary {
    pub id: ProjectId,
    pub name: ProjectName,
}

/// Rename a Project. Its Environments keep the Namespaces they run in on the Servers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct RenameProject {
    /// The Project, by its current name.
    pub project: ProjectName,
    /// Its new name, unique in the Organization.
    pub name: ProjectName,
}

/// Create an Environment in a Project: a Copy of another of its Environments, or Empty.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CreateEnvironment {
    /// Minted by the caller: sending the same command again with it returns the first
    /// result.
    pub id: EnvironmentId,
    /// The Project to create it in; omitted means the Organization's only Project.
    #[serde(default)]
    pub project: Option<ProjectName>,
    /// Its name, unique in the Project.
    pub name: EnvironmentName,
    /// The region its Services run in until it says otherwise, as the Servers' `region`
    /// label names it. Omitted means default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<String>", optional)]
    pub region: Option<Region>,
    /// Copy this Environment of the Project: its Services, Volumes, Configs, settings
    /// and plain variables arrive as staged changes to review and deploy, and each
    /// sealed variable arrives Not set. The new one keeps its name only as a label,
    /// and runs its own Services with empty data. Omitted makes it Empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<EnvironmentName>,
}

/// The new Environment, and what a Copy staged in it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct EnvironmentCreated {
    pub environment: EnvironmentSummary,
    /// The Environment it was copied from; none for an Empty one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub copied_from: Option<EnvironmentName>,
    /// The nodes a Copy staged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::NodeName>>", optional)]
    pub staged: Vec<crate::NodeName>,
    /// Its sealed variables that arrived Not set: a Deploy leaves each out until
    /// someone sets it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::review::history::NotSetVariable>>", optional)]
    pub not_set: Vec<crate::review::history::NotSetVariable>,
}

/// Refuse `name` when another Project of the Organization has it.
fn name_free(tx: &mut dyn Tx, who: &Actor, name: &ProjectName) -> Result<(), RpcError> {
    let taken = tx.query(
        "SELECT id FROM config_project WHERE organization_id = ?1 AND name = ?2",
        &[who.organization.as_str().into(), name.as_str().into()],
    )?;
    let Some(row) = taken.first() else {
        return Ok(());
    };
    let id = row.parse::<ProjectId>(0, "Project")?;
    let message = match crate::removal::trashed(tx, crate::removal::Target::Project(id))? {
        true => {
            format!("A Project named {name} is in Trash: restore it, or delete it for good first")
        }
        false => format!("A Project named {name} already exists"),
    };
    Err(error::conflict(message, json!({ "project": name })))
}

pub(crate) fn create_project(
    tx: &mut dyn Tx,
    who: &Actor,
    create: &CreateProject,
    trusted: &Trusted,
) -> Result<ProjectCreated, RpcError> {
    name_free(tx, who, &create.name)?;
    refuse_unseen_region(create.region.as_ref(), trusted)?;
    crate::storage::ranked::unordered(crate::storage::ranked::Lock::project(&create.id));
    tx.execute(
        "INSERT INTO config_project (id, organization_id, name, default_environment_id, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        &[
            create.id.as_str().into(),
            who.organization.as_str().into(),
            create.name.as_str().into(),
            create.default_environment.as_str().into(),
            crate::storage::now().into(),
        ],
    )?;
    let project = Project {
        id: create.id.clone(),
        name: create.name.clone(),
        default_environment: create.default_environment.clone(),
    };
    let name = EnvironmentName::parse(DEFAULT_ENVIRONMENT).expect("a valid name");
    let default_environment = insert_environment(
        tx,
        who,
        &project,
        &create.default_environment,
        name,
        create.region.clone(),
    )?;
    Ok(ProjectCreated {
        project: ProjectSummary {
            id: create.id.clone(),
            name: create.name.clone(),
        },
        environment: default_environment,
    })
}

/// Refuse `region` when the caller looked at the Servers' regions and none is it.
fn refuse_unseen_region(region: Option<&Region>, trusted: &Trusted) -> Result<(), RpcError> {
    match (region, &trusted.regions) {
        (Some(region), Some(regions)) => crate::refuse_unknown_region(region, regions),
        _ => Ok(()),
    }
}

pub(crate) fn create_environment(
    tx: &mut dyn Tx,
    who: &Actor,
    create: &CreateEnvironment,
    trusted: &Trusted,
) -> Result<EnvironmentCreated, RpcError> {
    let project = scope::project(tx, who, create.project.as_ref())?;
    crate::removal::project_marked(tx, &project.id, &project.name)?;
    let taken = tx.query(
        "SELECT id FROM config_environment WHERE project_id = ?1 AND name = ?2",
        &[project.id.as_str().into(), create.name.as_str().into()],
    )?;
    if let Some(row) = taken.first() {
        let id = row.parse::<EnvironmentId>(0, "Environment")?;
        let message = match crate::removal::trashed(tx, crate::removal::Target::Environment(id))? {
            true => format!(
                "Project {} has an Environment named {} in Trash: restore it, or delete it for good first",
                project.name, create.name
            ),
            false => format!(
                "Project {} already has an Environment named {}",
                project.name, create.name
            ),
        };
        return Err(error::conflict(
            message,
            json!({ "project": project.name, "environment": create.name }),
        ));
    }
    refuse_unseen_region(create.region.as_ref(), trusted)?;
    let source = match &create.from {
        Some(from) => {
            let source = scope::lock(
                tx,
                who,
                &scope::EnvironmentRef {
                    project: Some(project.name.clone()),
                    environment: Some(from.clone()),
                },
            )?;
            crate::removal::marked(tx, &source)?;
            Some(source)
        }
        None => None,
    };
    match source {
        Some(source) => copy_into(
            tx,
            who,
            &project,
            &source,
            (&create.id, &create.name),
            trusted,
        ),
        None => Ok(EnvironmentCreated {
            environment: insert_environment(
                tx,
                who,
                &project,
                &create.id,
                create.name.clone(),
                create.region.clone(),
            )?,
            copied_from: None,
            staged: Vec::new(),
            not_set: Vec::new(),
        }),
    }
}

/// Make Environment `id` named `name` in `project`, a Copy of `source`, which the
/// caller locked: its Working State lands staged, its sealed values Not set.
pub(crate) fn copy_into(
    tx: &mut dyn Tx,
    who: &Actor,
    project: &Project,
    source: &scope::Environment,
    (id, name): (&EnvironmentId, &EnvironmentName),
    trusted: &Trusted,
) -> Result<EnvironmentCreated, RpcError> {
    let region = source.working.region.clone();
    insert_environment(tx, who, project, id, name.clone(), region)?;
    tx.execute(
        "UPDATE config_environment SET copied_from = ?2 WHERE id = ?1",
        &[id.as_str().into(), source.summary.name.as_str().into()],
    )?;
    let mut copy = scope::load_by_id(tx, id)?;
    copy.removed = source.removed.clone();
    let staged = crate::branch::copy(tx, who, source, &mut copy, trusted)?;
    Ok(EnvironmentCreated {
        environment: copy.summary,
        copied_from: Some(source.summary.name.clone()),
        staged,
        not_set: crate::branch::not_set(&copy.working)?,
    })
}

pub(crate) fn insert_environment(
    tx: &mut dyn Tx,
    who: &Actor,
    project: &Project,
    id: &EnvironmentId,
    name: EnvironmentName,
    region: Option<Region>,
) -> Result<EnvironmentSummary, RpcError> {
    let working = SavedEnvironmentIntent {
        version: 1,
        environment_slug: name.to_string(),
        services: Vec::new(),
        volumes: Vec::new(),
        configs: Vec::new(),
        region,
    };
    let revision = Revision(1);
    crate::storage::ranked::unordered(crate::storage::ranked::Lock::environment(id));
    tx.execute(
        "INSERT INTO config_environment \
         (id, organization_id, project_id, name, working_revision, working) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        &[
            id.as_str().into(),
            who.organization.as_str().into(),
            project.id.as_str().into(),
            name.as_str().into(),
            scope::revision_param(revision)?.into(),
            json_text(&working).as_str().into(),
        ],
    )?;
    Ok(EnvironmentSummary {
        id: id.clone(),
        project: project.name.clone(),
        name,
        revision,
    })
}

pub(crate) fn rename_project(
    tx: &mut dyn Tx,
    who: &Actor,
    rename: &RenameProject,
) -> Result<ProjectSummary, RpcError> {
    let project = scope::project(tx, who, Some(&rename.project))?;
    crate::removal::project_marked(tx, &project.id, &project.name)?;
    if rename.name != project.name {
        name_free(tx, who, &rename.name)?;
        crate::storage::ranked::take(crate::storage::ranked::Lock::project(&project.id));
        tx.execute(
            "UPDATE config_project SET name = ?1 WHERE id = ?2",
            &[rename.name.as_str().into(), project.id.as_str().into()],
        )?;
    }
    Ok(ProjectSummary {
        id: project.id,
        name: rename.name.clone(),
    })
}
