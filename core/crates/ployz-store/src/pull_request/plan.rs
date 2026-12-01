//! PR plans: which Environment a repository's previews copy, and the rule they deploy under.

use super::*;
use crate::storage::json_text;

pub(crate) fn set_plan(
    tx: &mut dyn Tx,
    who: &Actor,
    set: &SetPrPlan,
    trusted: &Trusted,
) -> Result<PrPlansView, RpcError> {
    let project = scope::project(tx, who, set.project.as_ref())?;
    scope::lock_project(tx, &project.id)?;
    let repository_id = &repository(tx, &project, &set.repository)?;
    // Under the plan's own lock, as everything that opens or closes its previews holds it.
    super::preview::lock_plan(tx, &project.id, *repository_id)?;
    let mut plan = load(tx, &project.id, *repository_id)?.unwrap_or_default();
    if let Some(name) = &set.start_from {
        let environment = scope::environment(
            tx,
            who,
            &EnvironmentRef {
                project: Some(project.name.clone()),
                environment: Some(name.clone()),
            },
        )?;
        if pr_environment(tx, &environment.summary.id)? {
            return Err(error::invalid(
                format!("{name} is a PR Environment: start from one that isn't"),
                json!({ "start_from": name }),
            ));
        }
        plan.start_from = Some(environment.summary.id);
    }
    if let Some(rule) = &set.preview_rule {
        super::preview::signed(rule, trusted)?;
        super::preview::fit(tx, who, (&project.id, &plan, *repository_id), rule, trusted)?;
        let cap = plan
            .preview
            .as_ref()
            .map_or(super::preview::DEFAULT_CAP, |kept| kept.cap);
        plan.preview = Some(super::preview::StoredPreview {
            rule: (**rule).clone(),
            cap,
        });
    }
    if let Some(cap) = set.preview_cap {
        let Some(preview) = &mut plan.preview else {
            return Err(error::invalid(
                "Keep a preview rule first: the cap counts its previews",
                json!({}),
            ));
        };
        preview.cap = cap;
    }
    let name = set.repository.as_str();
    crate::storage::ranked::take(crate::storage::ranked::Lock::plan(
        &project.id,
        *repository_id,
    ));
    tx.execute(
        "INSERT INTO config_pr_plan (project_id, repository_id, organization_id, repository, plan) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (project_id, repository_id) DO UPDATE SET repository = excluded.repository, plan = excluded.plan",
        &[
            project.id.as_str().into(),
            (*repository_id).into(),
            who.organization.as_str().into(),
            name.into(),
            json_text(&plan).as_str().into(),
        ],
    )?;
    plans(
        tx,
        who,
        &PrPlansQuery {
            project: Some(project.name),
        },
    )
}

pub(crate) fn plans(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &PrPlansQuery,
) -> Result<PrPlansView, RpcError> {
    let project = scope::project(tx, who, query.project.as_ref())?;
    let mut plans = Vec::new();
    for Repository {
        id: repository_id,
        name,
        installation_id,
    } in repositories(tx, &project.id)?
    {
        let stored = load(tx, &project.id, repository_id)?.unwrap_or_default();
        let start = match &stored.start_from {
            Some(id) => start_from(tx, id)?,
            None => None,
        };
        plans.push(PrPlan {
            repository: name,
            repository_id,
            installation_id,
            start_from: start.map(|start| start.summary.name),
            preview: stored.preview.as_ref().and_then(Option::from),
        });
    }
    Ok(PrPlansView {
        project: ProjectSummary {
            id: project.id,
            name: project.name,
        },
        plans,
    })
}

/// Every repository a Service of the Project deploys from through the GitHub App,
/// by ID, with its name and installation, sorted by name.
/// The ID of `name`, a repository some Service of `project` deploys from.
pub(super) fn repository(
    tx: &mut dyn Tx,
    project: &scope::Project,
    name: &RepositoryName,
) -> Result<RepositoryId, RpcError> {
    let repositories = repositories(tx, &project.id)?;
    if let Some(repository) = repositories
        .iter()
        .find(|repository| repository.name == *name)
    {
        return Ok(repository.id);
    }
    let names = repositories
        .iter()
        .map(|repository| repository.name.as_str());
    Err(error::choices(
        format!(
            "No Service of Project {} deploys from {name} through the GitHub App",
            project.name
        ),
        name.as_str(),
        names,
    ))
}

pub(super) fn repositories(
    tx: &mut dyn Tx,
    project: &crate::id::ProjectId,
) -> Result<Vec<Repository>, RpcError> {
    let rows = tx.query(
        "SELECT id FROM config_environment WHERE project_id = ?1 ORDER BY id",
        &[project.as_str().into()],
    )?;
    let mut found = std::collections::BTreeMap::new();
    for row in rows {
        let id = row.parse::<EnvironmentId>(0, "Environment ID")?;
        for service in scope::load_by_id(tx, &id)?.working.services {
            if let ServiceSource::Git {
                repository,
                repository_id,
                access: ServiceGitAccess::GithubInstallation { installation_id },
                ..
            } = service.config.source
            {
                let (Ok(id), Ok(name)) = (
                    RepositoryId::parse(repository_id),
                    RepositoryName::parse(repository),
                ) else {
                    return Err(error::corrupt("Git Service"));
                };
                found.entry(id).or_insert(Repository {
                    id,
                    name,
                    installation_id,
                });
            }
        }
    }
    let mut found: Vec<Repository> = found.into_values().collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// A repository a Project's Services deploy from through the GitHub App.
pub(super) struct Repository {
    pub(super) id: RepositoryId,
    pub(super) name: RepositoryName,
    installation_id: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_stored_with_pr_environment_fields_still_reads() {
        let text = concat!(
            r#"{"enabled":true,"start_from":"00000000-0000-4000-8000-000000000001","#,
            r#""copy":["lineage-2"],"setup":[{"lineage":"lineage-1","command":"pnpm db:seed"}],"#,
            r#""remove_on_close":false,"include_bots":false}"#,
        );
        let stored: Stored = serde_json::from_str(text).unwrap();
        assert!(stored.start_from.is_some() && stored.preview.is_none());
    }
}
