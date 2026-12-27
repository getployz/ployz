//! Whether a signed commit belongs to its repository, and its files, read from GitHub on
//! this Machine.
//!
//! GitHub serves any commit of a repository's fork network through the repository's own
//! URL, so a commit counts only when the signed ref reaches it or a pull request of the
//! repository holds it. Neither answer takes Cloud's word.

use std::{io::Write as _, time::Duration};

use futures_util::StreamExt as _;
use ployz_core::authority::CommitSha;
use reqwest::{StatusCode, header};
use serde::Deserialize;
use thiserror::Error;
use url::Url;

use super::head::{GithubApi, GithubToken};

const TARBALL_TIMEOUT: Duration = Duration::from_secs(600);
const TARBALL_LIMIT: u64 = 2 << 30;
/// The only host GitHub redirects a tarball to.
const CODELOAD: &str = "codeload.github.com";

#[derive(Debug, Error)]
pub enum SourceError {
    #[error("{git_ref} is not a branch name")]
    Ref { git_ref: String },
    #[error(
        "GitHub names the signed repository {named} now, not {repository}. Change a setting of a Service that deploys from it and deploy, to approve the new name."
    )]
    Renamed { repository: String, named: String },
    #[error(
        "The repository moved to another GitHub owner since the automatic deploy rule was approved"
    )]
    Transferred,
    #[error("GitHub did not show the branch's head")]
    Head(#[source] super::head::HeadError),
    #[error("GitHub shows no commit {commit} this Server can read")]
    Unreadable { commit: String },
    #[error(
        "commit {commit} isn't on {git_ref} or in a pull request of the repository, so this server won't build it"
    )]
    Unreachable { commit: String, git_ref: String },
    #[error("GitHub did not answer for the commit")]
    Unavailable(#[source] reqwest::Error),
    #[error("GitHub answered {status} for the commit")]
    Status { status: StatusCode },
    #[error("GitHub's answer for the commit is malformed")]
    Malformed,
    #[error("the commit's files are larger than this server downloads")]
    TooLarge,
    #[error("this server could not keep the commit's files")]
    Io(#[from] std::io::Error),
}

#[derive(Deserialize)]
struct Named {
    full_name: String,
    owner: Owner,
}

#[derive(Deserialize)]
struct Owner {
    id: u64,
}

#[derive(Deserialize)]
struct Comparison {
    status: String,
}

#[derive(Deserialize)]
struct Pull {
    base: PullBase,
}

#[derive(Deserialize)]
struct PullBase {
    repo: PullRepo,
}

#[derive(Deserialize)]
struct PullRepo {
    id: u64,
}

impl GithubApi {
    /// Refuse `commit` unless `git_ref` of repository `repository_id` reaches it, or a pull
    /// request of the repository holds it.
    ///
    /// # Errors
    /// Returns [`SourceError::Unreachable`] for a commit only the fork network holds,
    /// [`SourceError::Ref`] for a ref name git does not allow, and the other variants when
    /// GitHub does not answer plainly.
    pub async fn reachable(
        &self,
        (repository_id, repository): (u64, &str),
        git_ref: &str,
        commit: CommitSha,
        credential: Option<&GithubToken>,
    ) -> Result<(), SourceError> {
        let named = self.named(repository_id, commit, credential).await?;
        if !named.full_name.eq_ignore_ascii_case(repository) {
            return Err(SourceError::Renamed {
                repository: repository.to_owned(),
                named: named.full_name,
            });
        }
        let head = match self.branch_head(repository_id, git_ref, credential).await {
            Ok(head) => Some(head),
            Err(super::head::HeadError::Branch { .. }) => {
                return Err(SourceError::Ref {
                    git_ref: git_ref.to_owned(),
                });
            }
            Err(super::head::HeadError::Unreadable { .. }) => None,
            Err(error) => return Err(SourceError::Head(error)),
        };
        if let Some(head) = head {
            let mut compare = self.repository(repository_id);
            compare
                .path_segments_mut()
                .expect("the API URL has a path")
                .extend(["compare", &format!("{}...{commit}", head.commit)]);
            if let Some(bytes) = self.read(compare, commit, credential).await? {
                let comparison: Comparison =
                    serde_json::from_slice(&bytes).map_err(|_| SourceError::Malformed)?;
                if comparison.status == "identical" || comparison.status == "behind" {
                    return Ok(());
                }
            }
        }
        let mut pulls = self.repository(repository_id);
        pulls
            .path_segments_mut()
            .expect("the API URL has a path")
            .extend(["commits", &commit.to_string(), "pulls"]);
        if let Some(bytes) = self.read(pulls, commit, credential).await? {
            let pulls: Vec<Pull> =
                serde_json::from_slice(&bytes).map_err(|_| SourceError::Malformed)?;
            if pulls.iter().any(|pull| pull.base.repo.id == repository_id) {
                return Ok(());
            }
        }
        Err(SourceError::Unreachable {
            commit: commit.to_string(),
            git_ref: git_ref.to_owned(),
        })
    }

    /// Refuse a repository GitHub no longer lists under `owner_id`, as after a transfer, or one
    /// that `repository`, the name the person who signed the rule read, isn't or wasn't: Cloud
    /// gives the client that signs both the name and `repository_id`.
    ///
    /// # Errors
    /// Returns [`SourceError::Transferred`] or [`SourceError::Renamed`], and the other variants
    /// when GitHub does not answer plainly.
    pub async fn is_signed(
        &self,
        (repository_id, repository): (u64, &str),
        owner_id: u64,
        commit: CommitSha,
        credential: Option<&GithubToken>,
    ) -> Result<(), SourceError> {
        let named = self.named(repository_id, commit, credential).await?;
        if named.owner.id != owner_id {
            return Err(SourceError::Transferred);
        }
        if named.full_name.eq_ignore_ascii_case(repository)
            || self
                .was_named(repository_id, repository, credential)
                .await?
        {
            return Ok(());
        }
        Err(SourceError::Renamed {
            repository: repository.to_owned(),
            named: named.full_name,
        })
    }

    /// Whether GitHub redirects `repository` to `repository_id`, as it does a renamed
    /// repository's old name until another repository takes it.
    async fn was_named(
        &self,
        repository_id: u64,
        repository: &str,
        credential: Option<&GithubToken>,
    ) -> Result<bool, SourceError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("the API URL has a path")
            .pop_if_empty()
            .push("repos")
            .extend(repository.split('/'));
        let answer =
            (self.request(url, credential).send().await).map_err(SourceError::Unavailable)?;
        let moved = (answer.headers().get(header::LOCATION))
            .filter(|_| answer.status().is_redirection())
            .and_then(|location| self.base.join(location.to_str().ok()?).ok());
        Ok(moved.is_some_and(|moved| moved == self.repository(repository_id)))
    }

    async fn named(
        &self,
        repository_id: u64,
        commit: CommitSha,
        credential: Option<&GithubToken>,
    ) -> Result<Named, SourceError> {
        match self
            .read(self.repository(repository_id), commit, credential)
            .await?
        {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| SourceError::Malformed),
            None => Err(SourceError::Unreadable {
                commit: commit.to_string(),
            }),
        }
    }

    /// Download `commit` of repository `repository_id` as GitHub's gzipped tarball into
    /// `into`.
    ///
    /// # Errors
    /// Returns [`SourceError::Unreadable`] when GitHub serves no such commit to this
    /// credential, [`SourceError::TooLarge`] past the size limit, and the other variants
    /// when GitHub does not answer plainly or the file can't be written.
    pub async fn tarball(
        &self,
        repository_id: u64,
        commit: CommitSha,
        credential: Option<&GithubToken>,
        into: &mut std::fs::File,
    ) -> Result<(), SourceError> {
        let mut url = self.repository(repository_id);
        url.path_segments_mut()
            .expect("the API URL has a path")
            .extend(["tarball", &commit.to_string()]);
        let response = self
            .request(url, credential)
            .timeout(TARBALL_TIMEOUT)
            .send()
            .await
            .map_err(SourceError::Unavailable)?;
        let response = match response.status() {
            StatusCode::FOUND => {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|location| location.to_str().ok())
                    .and_then(|location| Url::parse(location).ok())
                    .filter(|location| {
                        location.host_str() == Some(CODELOAD)
                            || location.origin() == self.base.origin()
                    })
                    .ok_or(SourceError::Malformed)?;
                self.client
                    .get(location)
                    .timeout(TARBALL_TIMEOUT)
                    .send()
                    .await
                    .map_err(SourceError::Unavailable)?
            }
            _ => response,
        };
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED => {
                return Err(SourceError::Unreadable {
                    commit: commit.to_string(),
                });
            }
            status => return Err(SourceError::Status { status }),
        }
        let mut written = 0u64;
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(SourceError::Unavailable)?;
            written += chunk.len() as u64;
            if written > TARBALL_LIMIT {
                return Err(SourceError::TooLarge);
            }
            into.write_all(&chunk)?;
        }
        into.flush()?;
        Ok(())
    }

    fn repository(&self, repository_id: u64) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("the API URL has a path")
            .pop_if_empty()
            .extend(["repositories", &repository_id.to_string()]);
        url
    }

    fn request(&self, url: Url, credential: Option<&GithubToken>) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .get(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(GithubToken(token)) = credential {
            request = request.bearer_auth(token.as_str());
        }
        request
    }

    async fn read(
        &self,
        url: Url,
        commit: CommitSha,
        credential: Option<&GithubToken>,
    ) -> Result<Option<bytes::Bytes>, SourceError> {
        let response = self
            .request(url, credential)
            .send()
            .await
            .map_err(SourceError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY => return Ok(None),
            StatusCode::UNAUTHORIZED => {
                return Err(SourceError::Unreadable {
                    commit: commit.to_string(),
                });
            }
            status => return Err(SourceError::Status { status }),
        }
        response
            .bytes()
            .await
            .map(Some)
            .map_err(SourceError::Unavailable)
    }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
