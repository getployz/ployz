use ployz_core::RpcErrorCode;
use ployz_store::{
    DeployPullRequestPreview, NotDeployed, PrPlansQuery, PreviewOutcome, PreviewRow, PreviewsQuery,
    PreviewsView, ProjectName, PullRequestNumber, RepositoryName,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::machine::{Cx, Effect, Stop, Tool};
use super::refusal::Refusal;
use super::step::Gate;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preview {
    /// Omit if only one.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    repository: Option<RepositoryName>,
    /// Pull request to deploy, in every Project previewing it.
    #[serde(default)]
    #[schemars(range(min = 1))]
    deploy: Option<u64>,
}

impl Tool for Preview {
    const NAME: &'static str = "preview";
    const TITLE: &'static str = "List or deploy pull request previews";
    const DESCRIPTION: &'static str = "List or deploy pull request previews.";
    const GATE: Gate = Gate::Store;
    const EFFECT: Effect = Effect::Change { idempotent: true };

    fn example() -> Value {
        json!({ "repository": "acme/web", "deploy": 42 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let project = cx.scope_in(None, None).project;
        let repository = match self.repository {
            Some(repository) => repository,
            None => only_repository(cx, project.clone())?,
        };
        let number = self
            .deploy
            .map(PullRequestNumber::parse)
            .transpose()
            .map_err(|_| Refusal::invalid("deploy takes a pull request's number", "deploy"))?;
        let view = cx.one(&PreviewsQuery {
            project,
            repository,
            number,
        })?;
        let Some(number) = number else {
            return Ok(listing(&view));
        };
        let Some(row) = view.pull_requests.iter().find(|row| row.number == number) else {
            return Err(Refusal::not_found(format!(
                "No pull request #{number} in {}",
                view.repository
            ))
            .into());
        };
        let Some(head) = row.head.clone() else {
            return Err(Refusal::conflict(format!(
                "Pull request #{number} has no commit to deploy yet"
            ))
            .into());
        };
        if let PreviewOutcome::NotDeployed {
            why: Some(why @ (NotDeployed::Failed { .. } | NotDeployed::NotCovered { .. })),
        } = &row.preview
        {
            let start_from = view.settings.as_ref().map(|settings| &settings.start_from);
            return Err(Refusal::new(
                RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
                format!(
                    "#{number} needs a person: {}. Deploying it again would replace any failed preview and delete its data",
                    why.reason(start_from)
                ),
            )
            .into());
        }
        let deployed = cx.write(&DeployPullRequestPreview {
            repository_id: view.repository_id,
            number,
            head: head.clone(),
            approval: None,
            keep_failed: Some(true),
        })?;
        Ok(json!({
            "repository": view.repository,
            "number": number,
            "commit": head,
            "deployments": deployed
                .admitted
                .iter()
                .map(|admitted| &admitted.deployment.id)
                .collect::<Vec<_>>(),
            "skipped": deployed
                .skipped
                .iter()
                .map(|skipped| skipped.reason.as_str())
                .collect::<Vec<_>>(),
        }))
    }
}

fn only_repository(cx: &mut Cx<'_>, project: Option<ProjectName>) -> Result<RepositoryName, Stop> {
    let plans = cx.one(&PrPlansQuery { project })?;
    match plans.plans.as_slice() {
        [only] => Ok(only.repository.clone()),
        [] => Err(Refusal::not_found(format!(
            "No Service in {} deploys from a GitHub repository through the GitHub App, so it has no previews",
            plans.project.name
        ))
        .into()),
        several => Err(Refusal::invalid(
            "Name the repository whose previews to use",
            "repository",
        )
        .with_valid(several.iter().map(|plan| plan.repository.as_str()))
        .into()),
    }
}

fn listing(view: &PreviewsView) -> Value {
    let start_from = view.settings.as_ref().map(|settings| &settings.start_from);
    json!({
        "repository": view.repository,
        "on": view.settings.is_some(),
        "start_from": start_from,
        "live": view.live,
        "limit": view.limit,
        "pull_requests": view
            .pull_requests
            .iter()
            .map(|row| shown(row, start_from))
            .collect::<Vec<_>>(),
    })
}

fn shown(row: &PreviewRow, start_from: Option<&ployz_store::EnvironmentName>) -> Value {
    let mut shown = json!({
        "number": row.number,
        "title": row.title,
        "author": row.author,
        "commit": row.head,
    });
    let state = match &row.preview {
        PreviewOutcome::Live {
            environment,
            address,
            head,
            server,
            newer,
        } => json!({
            "state": "live",
            "environment": environment,
            "address": address,
            "commit": head,
            "server": server,
            "newer": newer,
        }),
        PreviewOutcome::Deploying {
            environment,
            deployment,
            head,
        } => json!({
            "state": "deploying",
            "environment": environment,
            "deployment": deployment,
            "commit": head,
        }),
        PreviewOutcome::NotDeployed { why } => json!({
            "state": "not_deployed",
            "why": why.as_ref().map(|why| why.reason(start_from)),
        }),
        PreviewOutcome::Closed => json!({ "state": "closed" }),
    };
    if let (Value::Object(fields), Value::Object(state)) = (&mut shown, state) {
        fields.extend(state.into_iter().filter(|(_, value)| !value.is_null()));
    }
    shown
}
