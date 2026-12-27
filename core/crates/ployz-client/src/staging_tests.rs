use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use ployz_core::patch::{Edit, Patch, ServiceChange};
use ployz_core::{EnvValue, Namespace, ServiceId, ServiceName};

use super::*;

fn namespace(name: &str) -> Namespace {
    Namespace::parse(name).unwrap()
}

fn files(dir: &Path) -> PatchFiles {
    PatchFiles::new(
        &dir.join("config.toml"),
        &SealingPublicKey::from_bytes([7; 32]),
    )
}

fn var(key: &str, to: &str) -> Edit {
    Edit::Var {
        key: key.to_owned(),
        from: None,
        to: Some(EnvValue::Text(to.to_owned())),
    }
}

fn web() -> (ServiceId, ServiceName) {
    (
        ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        ServiceName::parse("web").unwrap(),
    )
}

#[derive(Debug)]
enum Failed {
    Staging,
    Edit,
}

impl From<StagingError> for Failed {
    fn from(_: StagingError) -> Self {
        Self::Staging
    }
}

#[tokio::test]
async fn an_edit_saves_the_patch_bytes_owner_only_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let files = files(dir.path());
    let staging = Staging::Files(files.clone());
    let shop = namespace("shop--production");
    let (id, name) = web();

    let patch = staging
        .update::<Failed>(&shop, |patch| {
            patch.stage(id, name.clone(), var("LOG_LEVEL", "debug"));
            Ok(())
        })
        .await
        .unwrap();

    let path = files.path(&shop);
    assert_eq!(
        path,
        dir.path()
            .join("patches")
            .join(hex::encode([7; 32]))
            .join("shop--production.json")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), patch.to_json());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        OWNER_ONLY
    );
    let lock = path.with_extension("lock");
    assert_eq!(
        fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
        0o600
    );
    for dir in [
        path.parent().unwrap(),
        path.parent().unwrap().parent().unwrap(),
    ] {
        assert_eq!(
            fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700,
            "{}",
            dir.display()
        );
    }
    assert_eq!(staging.read(&shop).await.unwrap(), patch);
}

#[tokio::test]
async fn nothing_staged_reads_as_an_empty_patch_and_discard_removes_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let staging = Staging::Files(files(dir.path()));
    let shop = namespace("shop--staging");
    let (id, name) = web();

    assert_eq!(
        staging.read(&shop).await.unwrap(),
        Patch::empty(shop.clone())
    );
    assert!(!staging.discard(&shop).await.unwrap());
    // An edit that changes nothing leaves no file to list as an Environment.
    staging.update::<Failed>(&shop, |_| Ok(())).await.unwrap();
    assert!(staging.drafts().await.unwrap().is_empty());

    let staged = staging
        .update::<Failed>(&shop, |patch| {
            patch.stage(id, name.clone(), var("A", "1"));
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        staging.drafts().await.unwrap(),
        std::slice::from_ref(&staged)
    );
    // Forgetting an emptied Environment never drops what is staged in it.
    assert!(!staging.forget_if_empty(&shop).await.unwrap());
    assert_eq!(staging.drafts().await.unwrap(), [staged]);
    assert!(staging.discard(&shop).await.unwrap());
    assert!(staging.drafts().await.unwrap().is_empty());

    // A deploy that shipped everything leaves an empty Patch, which forgetting removes.
    staging
        .update::<Failed>(&shop, |patch| {
            patch.stage(id, name.clone(), var("A", "1"));
            Ok(())
        })
        .await
        .unwrap();
    staging
        .update::<Failed>(&shop, |patch| {
            patch.unstage(&id);
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        staging.drafts().await.unwrap(),
        [Patch::empty(shop.clone())]
    );
    assert!(staging.forget_if_empty(&shop).await.unwrap());
    assert!(staging.drafts().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_edit_leaves_the_saved_patch_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let files = files(dir.path());
    let staging = Staging::Files(files.clone());
    let shop = namespace("shop--production");
    let (id, name) = web();
    staging
        .update::<Failed>(&shop, |patch| {
            patch.stage(id, name.clone(), var("A", "1"));
            Ok(())
        })
        .await
        .unwrap();
    let before = fs::read(files.path(&shop)).unwrap();

    let failed = staging
        .update(&shop, |patch| {
            patch.stage(id, name.clone(), var("B", "2"));
            Err(Failed::Edit)
        })
        .await;

    assert!(matches!(failed, Err(Failed::Edit)));
    assert_eq!(fs::read(files.path(&shop)).unwrap(), before);
}

#[tokio::test]
async fn a_file_holding_another_environment_or_no_patch_is_refused_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let files = files(dir.path());
    let staging = Staging::Files(files.clone());
    let shop = namespace("shop--production");
    let path = files.path(&shop);
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    let other = Patch::empty(namespace("shop--staging")).to_json();
    fs::write(&path, &other).unwrap();
    assert!(matches!(
        staging.read(&shop).await,
        Err(StagingError::Foreign { .. })
    ));

    fs::write(&path, "{\"namespace\":").unwrap();
    let refused = staging.update::<StagingError>(&shop, |_| Ok(())).await;
    assert!(matches!(refused, Err(StagingError::Unreadable { .. })));
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"namespace\":");
}

#[test]
fn edits_from_commands_running_at_once_all_land() {
    let dir = tempfile::tempdir().unwrap();
    let staging = Arc::new(Staging::Files(files(dir.path())));
    let shop = namespace("shop--production");
    let (id, name) = web();

    let writers: Vec<_> = (0..8)
        .map(|n| {
            let staging = Arc::clone(&staging);
            let (shop, name) = (shop.clone(), name.clone());
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap();
                runtime
                    .block_on(staging.update::<Failed>(&shop, |patch| {
                        patch.stage(id, name.clone(), var(&format!("VAR_{n}"), "x"));
                        // real-wait: widens the window a lost update needs; the race has no event to await.
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        Ok(())
                    }))
                    .unwrap();
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap();
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let patch = runtime.block_on(staging.read(&shop)).unwrap();
    let ployz_core::patch::ServiceChange::Edit { edits, .. } = &patch.services()[&id] else {
        panic!("web is edited");
    };
    assert_eq!(edits.len(), 8);
}

/// A Cloud inbox whose staging for `shop--production` stands at `revision` holding `held`,
/// logging every request as `ROUTE BODY`.
fn inbox(
    agent: bool,
    answers: impl Fn(&str, &str) -> (u16, serde_json::Value) + Send + 'static,
) -> (Staging, Arc<std::sync::Mutex<Vec<String>>>) {
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&log);
    let cloud = crate::cloud::account::testing::fake_cloud(move |route, body| {
        seen.lock().unwrap().push(format!("{route} {body}"));
        answers(route, body)
    });
    let credential = crate::cloud::account::testing::token(&cloud);
    (Staging::Inbox(Inbox::new(credential, agent)), log)
}

fn saved(patch: &Patch, revision: u64) -> serde_json::Value {
    serde_json::json!({ "namespace": patch.namespace(), "patch": patch, "revision": revision })
}

/// Ployz Cloud writes both answers, as `dashboard/src/modules/drafts/staged-source.ts` and
/// `modules/agent/ships.cli.server.ts` shape them.
#[tokio::test]
async fn cloud_says_where_a_new_service_builds_from_and_how_its_first_build_goes() {
    let shop = namespace("shop--production");
    let (_, name) = web();
    let (staging, log) = inbox(false, move |route, _| match route {
        "GET /api/cli/drafts/shop--production" => {
            let mut saved = saved(&Patch::empty(namespace("shop--production")), 3);
            saved["sources"] = serde_json::json!({ "web": {
                "repository": "acme/shop", "repository_id": 7, "owner_id": 70, "branch": "main",
                "root_dir": "/apps/web",
                "build": { "buildMethod": "railpack", "dockerfilePath": null, "command": null },
            } });
            (200, saved)
        }
        "POST /api/cli/ships/shop--production?service=web" => (
            200,
            serde_json::json!({ "state": "waiting", "commit": null, "reason": null }),
        ),
        "GET /api/cli/ships/shop--production?service=web" => (
            200,
            serde_json::json!({ "state": "failed", "commit": "b".repeat(40), "reason": "no Dockerfile" }),
        ),
        other => panic!("unexpected {other}"),
    });
    let sources = staging.sources(&shop).await.unwrap();
    assert_eq!(sources[&name].owner_id, 70);
    let asked = staging.ship(&shop, &name, true).await.unwrap().unwrap();
    assert_eq!(asked.state, ShipState::Waiting);
    let ended = staging.ship(&shop, &name, false).await.unwrap().unwrap();
    assert_eq!(ended.state, ShipState::Failed);
    assert_eq!(ended.reason.as_deref(), Some("no Dockerfile"));
    assert_eq!(log.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_cloud_save_names_the_revision_it_read_and_lands_again_on_one_saved_meanwhile() {
    let shop = namespace("shop--production");
    let (id, name) = web();
    let mut theirs = Patch::empty(shop.clone());
    theirs.stage(id, name.clone(), var("THEIRS", "1"));
    let (stale, current) = (Patch::empty(shop.clone()), theirs.clone());
    let posts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&posts);
    let (staging, log) = inbox(false, move |route, _| match route {
        "GET /api/cli/drafts/shop--production" => (200, saved(&stale, 3)),
        "POST /api/cli/drafts/shop--production" => {
            match counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => (
                    409,
                    serde_json::json!({ "error": { "code": "conflict", "message": "stale", "details": saved(&current, 4) } }),
                ),
                _ => (200, saved(&current, 5)),
            }
        }
        other => panic!("unexpected {other}"),
    });

    let landed = staging
        .update::<Failed>(&shop, |patch| {
            patch.stage(id, name.clone(), var("MINE", "2"));
            Ok(())
        })
        .await
        .unwrap();

    let ServiceChange::Edit { edits, .. } = &landed.services()[&id] else {
        panic!("web is edited");
    };
    assert_eq!(edits.len(), 2, "my edit lands on theirs, keeping both");
    let log = log.lock().unwrap();
    let saves: Vec<&String> = log.iter().filter(|line| line.starts_with("POST")).collect();
    assert!(saves[0].contains("\"revision\":3"), "{saves:?}");
    assert!(
        saves[1].contains("\"revision\":4") && saves[1].contains("THEIRS"),
        "{saves:?}"
    );
}

#[tokio::test]
async fn an_agent_edit_reaches_cloud_only_as_a_proposal_and_never_saves_staging() {
    let shop = namespace("shop--production");
    let (id, name) = web();
    let (staging, log) = inbox(true, |route, _| match route {
        "POST /api/cli/drafts/shop--production/proposals" => {
            (200, serde_json::json!({ "id": "p1" }))
        }
        other => panic!("an agent reached {other}"),
    });

    staging
        .update::<Failed>(&shop, |patch| {
            patch.stage(id, name.clone(), var("A", "1"));
            Ok(())
        })
        .await
        .unwrap();

    assert!(staging.proposes());
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].contains("\"A\""), "{log:?}");
}
