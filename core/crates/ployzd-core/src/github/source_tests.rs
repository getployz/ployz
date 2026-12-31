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
const MAIN_HEAD: &str = "5555555555555555555555555555555555555555";

async fn named(Path(id): Path<u64>) -> Response {
    if id != REPOSITORY {
        return AxumStatus::NOT_FOUND.into_response();
    }
    Json(json!({"full_name": "Acme/Web", "owner": {"id": 7}})).into_response()
}

async fn head(Path((id, branch)): Path<(u64, String)>) -> Response {
    if id != REPOSITORY || branch != "main" {
        return AxumStatus::NOT_FOUND.into_response();
    }
    Json(json!({"ref": "refs/heads/main", "object": {"type": "commit", "sha": MAIN_HEAD}}))
        .into_response()
}

async fn compare(Path((id, basehead)): Path<(u64, String)>) -> Response {
    if id != REPOSITORY {
        return AxumStatus::NOT_FOUND.into_response();
    }
    let status = match basehead.split_once("...") {
        Some((MAIN_HEAD, ON_MAIN)) => "behind",
        Some((MAIN_HEAD, _)) => "diverged",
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

/// GitHub's answer for a repository by name: one that was renamed redirects to its ID.
async fn by_name(Path((owner, name)): Path<(String, String)>) -> Response {
    let id = match (owner.as_str(), name.as_str()) {
        ("acme", "old-web") => REPOSITORY,
        ("acme", "sold") => 7,
        _ => return AxumStatus::NOT_FOUND.into_response(),
    };
    let location = format!("/repositories/{id}");
    (AxumStatus::MOVED_PERMANENTLY, [("location", location)]).into_response()
}

async fn api() -> GithubApi {
    let app = Router::new()
        .route("/repositories/{id}", get(named))
        .route("/repos/{owner}/{name}", get(by_name))
        .route("/repositories/{id}/git/ref/heads/{*branch}", get(head))
        .route("/repositories/{id}/compare/{*basehead}", get(compare))
        .route("/repositories/{id}/commits/{commit}/pulls", get(pulls));
    serving(app).await
}

async fn serving(app: Router) -> GithubApi {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    GithubApi::built(
        || ployz_core::http_client_builder().redirect(reqwest::redirect::Policy::none()),
        base,
    )
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_download_lasts_while_bytes_arrive_and_ends_when_they_stop() {
    const STALLED: &str = "6666666666666666666666666666666666666666";
    const CHUNKS: usize = 24;
    tokio::spawn(async {
        loop {
            // real-wait: loopback sockets need real time to deliver bytes between clock steps.
            std::thread::sleep(std::time::Duration::from_millis(1));
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
    });
    let tarball = async |Path((_, commit)): Path<(u64, String)>| {
        let chunks = futures_util::stream::unfold(0, move |sent| {
            let stuck = commit == STALLED && sent == 1;
            async move {
                if stuck {
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(super::super::head::DOWNLOAD_READ_TIMEOUT / 2).await;
                (sent < CHUNKS).then(|| (Ok::<_, std::io::Error>("files"), sent + 1))
            }
        });
        axum::body::Body::from_stream(chunks)
    };
    let api =
        serving(Router::new().route("/repositories/{id}/tarball/{commit}", get(tarball))).await;
    let download = async |commit| {
        let mut into = tempfile::tempfile().unwrap();
        let commit = CommitSha::parse(commit).unwrap();
        api.tarball(REPOSITORY, commit, None, &mut into).await?;
        Ok::<_, SourceError>(into.metadata().unwrap().len())
    };

    assert_eq!(download(ON_MAIN).await.unwrap(), 120);
    assert!(matches!(
        download(STALLED).await,
        Err(SourceError::Unavailable(_))
    ));
}

async fn reachable(commit: &str) -> Result<(), SourceError> {
    api()
        .await
        .reachable(
            (REPOSITORY, "acme/web"),
            "main",
            CommitSha::parse(commit).unwrap(),
            None,
        )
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

#[tokio::test]
async fn a_repository_github_names_otherwise_than_signed_is_refused() {
    let refused = api()
        .await
        .reachable(
            (REPOSITORY, "acme/other"),
            "main",
            CommitSha::parse(ON_MAIN).unwrap(),
            None,
        )
        .await;
    assert!(matches!(refused, Err(SourceError::Renamed { .. })));
}

#[tokio::test]
async fn a_rules_repository_is_the_one_its_signer_read_or_that_was_renamed_from_it() {
    let api = api().await;
    let signed = async |repository| {
        let commit = CommitSha::parse(MAIN_HEAD).unwrap();
        api.is_signed((REPOSITORY, repository), 7, commit, None)
            .await
    };
    for repository in ["acme/web", "acme/old-web"] {
        assert!(signed(repository).await.is_ok(), "{repository}");
    }
    for repository in ["acme/sold", "acme/never"] {
        assert!(
            matches!(signed(repository).await, Err(SourceError::Renamed { .. })),
            "{repository}"
        );
    }
}
