use ployz_core::config::{ServiceGitAccess, ServiceSource};
use ployz_core::{RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::Actor;
use crate::id::{BranchName, CommitSha, EnvironmentId, RepositoryId, RepositoryName};
use crate::scope::{EnvironmentRef, EnvironmentSummary};
use crate::storage::Tx;

/// Where each Git Service of an Environment's Saved State runs against its branch, and
/// each image Service against its tag.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SourcesQuery {
    #[serde(default)]
    pub environment: EnvironmentRef,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SourcesView {
    pub environment: EnvironmentSummary,
    pub sources: Vec<SourceState>,
    /// Each image Service that runs a tag on a public registry.
    pub images: Vec<crate::ImageFreshness>,
}

/// One Git Service's Running and Latest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceState {
    /// Its name in Saved State.
    pub service: ServiceName,
    /// Its node ID.
    pub id: String,
    pub repository: RepositoryName,
    pub repository_id: RepositoryId,
    pub access: ServiceGitAccess,
    pub branch: BranchName,
    pub auto_deploy: bool,
    /// The commit its Applied Deployment built; none before one applied it.
    pub running: Option<SourceCommit>,
    /// The branch's head as Cloud last saw it; none before it saw one.
    pub latest: Option<SourceCommit>,
    /// How far Running is from Latest; none when unknown.
    pub behind: Option<Behind>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SourceCommit {
    pub sha: CommitSha,
    /// The first line of its message, as GitHub says.
    pub title: Option<String>,
    /// When it was committed, as GitHub says (RFC 3339).
    pub at: Option<String>,
}

impl SourceCommit {
    const fn bare(sha: CommitSha) -> Self {
        Self {
            sha,
            title: None,
            at: None,
        }
    }
}

/// How Running stands against Latest.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Behind {
    UpToDate,
    /// Latest is `count` commits ahead of Running.
    Commits {
        count: u64,
    },
    /// Latest is `count` commits behind Running: the branch moved back.
    Older {
        count: u64,
    },
    /// Latest doesn't lead from Running: the branch was rewritten, or Running came from
    /// elsewhere.
    Changed,
}

pub(crate) fn states(
    tx: &mut dyn Tx,
    who: &Actor,
    query: &SourcesQuery,
) -> Result<SourcesView, RpcError> {
    let environment = crate::scope::environment(tx, who, &query.environment)?;
    let id = &environment.summary.id;
    let mut sources = Vec::new();
    let saved = crate::review::latest_saved(tx, id)?;
    for service in saved.iter().flat_map(|saved| &saved.intent.services) {
        let ServiceSource::Git {
            repository,
            repository_id,
            access,
            branch,
            ..
        } = &service.config.source
        else {
            continue;
        };
        let Some(branch) =
            crate::git::branch_name(branch).and_then(|name| BranchName::parse(name).ok())
        else {
            continue;
        };
        let repository_id = RepositoryId::parse(*repository_id)?;
        let running = running(tx, id, service)?;
        let latest = crate::automation::head(tx, &who.organization, repository_id, &branch)?;
        let behind = match (&running, &latest) {
            (Some(running), Some(latest)) if running == latest => Some(Behind::UpToDate),
            _ => None,
        };
        sources.push(SourceState {
            service: crate::scope::service_name(service)?,
            id: service.id.clone(),
            repository: RepositoryName::parse(repository.as_str())
                .map_err(|_| crate::error::corrupt("repository"))?,
            repository_id,
            access: access.clone(),
            branch,
            auto_deploy: crate::policy::load(tx, id, &service.id)?.auto_deploy,
            running: running.map(SourceCommit::bare),
            latest: latest.map(SourceCommit::bare),
            behind,
        });
    }
    let images = match &saved {
        Some(saved) => {
            crate::image_freshness::images(tx, (who.organization.as_str(), id), &saved.intent)?
        }
        None => Vec::new(),
    };
    Ok(SourcesView {
        environment: environment.summary,
        sources,
        images,
    })
}

fn running(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    service: &ployz_core::config::SavedServiceIntent,
) -> Result<Option<CommitSha>, RpcError> {
    let runtime_name = service.config.private_dns.as_str();
    let rows = tx.query(
        "SELECT b.commit_sha FROM config_build b \
         JOIN config_applied a ON a.deployment_id = b.deployment_id \
         WHERE a.environment_id = ?1 AND a.node_id = ?2 AND b.service = ?3 \
         AND b.commit_sha IS NOT NULL",
        &[
            environment.as_str().into(),
            service.id.as_str().into(),
            runtime_name.into(),
        ],
    )?;
    rows.first().map(|row| row.parse(0, "commit")).transpose()
}
