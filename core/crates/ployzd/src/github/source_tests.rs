use axum::{
    Json, Router,
    extract::Path,
    http::StatusCode as AxumStatus,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;

use super::*;

const REPOSITORY: u64 = 1_450_985_696;
const ON_MAIN: &str = "1111111111111111111111111111111111111111";
const IN_PULL: &str = "2222222222222222222222222222222222222222";
const FORKED: &str = "3333333333333333333333333333333333333333";
const OTHER_PULL: &str = "4444444444444444444444444444444444444444";

/// `main` reaches [`ON_MAIN`]; [`IN_PULL`] is a fork's commit in a pull request of this
/// repository, [`OTHER_PULL`] one in a pull request of another, and [`FORKED`] lives only
/// in the fork network.
async fn compare(Path((id, basehead)): Path<(u64, String)>) -> Response {
    if id != REPOSITORY {
        return AxumStatus::NOT_FOUND.into_response();
    }
    let status = match basehead.split_once("...") {
        Some(("main", ON_MAIN)) => "behind",
        Some(("main", _)) => "diverged",
        _ => return AxumStatus::NOT_FOUND.into_response(),
    };
    Json(json!({"status": status})).into_response()
}

async fn pulls(Path((id, commit)): Path<(u64, String)>) -> Response {
    if id != REPOSITORY {
        return AxumStatus::NOT_FOUND.into_response();
    }
    let base = match commit.as_str() {
        IN_PULL => REPOSITORY,
        OTHER_PULL => 7,
        _ => return Json(json!([])).into_response(),
    };
    Json(json!([{"number": 1, "base": {"repo": {"id": base}}}])).into_response()
}

async fn api() -> GithubApi {
    let app = Router::new()
        .route("/repositories/{id}/compare/{*basehead}", get(compare))
        .route("/repositories/{id}/commits/{commit}/pulls", get(pulls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    GithubApi::with(reqwest::Client::new(), base)
}

async fn reachable(commit: &str) -> Result<(), SourceError> {
    api()
        .await
        .reachable(REPOSITORY, "main", CommitSha::parse(commit).unwrap(), None)
        .await
}

#[tokio::test]
async fn a_commit_its_ref_reaches_is_the_repositorys() {
    assert!(reachable(ON_MAIN).await.is_ok());
}

#[tokio::test]
async fn a_commit_in_a_pull_request_of_the_repository_is_the_repositorys() {
    assert!(reachable(IN_PULL).await.is_ok());
}

#[tokio::test]
async fn a_commit_only_the_fork_network_holds_is_refused() {
    for commit in [FORKED, OTHER_PULL] {
        assert!(
            matches!(
                reachable(commit).await,
                Err(SourceError::Unreachable { .. })
            ),
            "{commit}"
        );
    }
}
