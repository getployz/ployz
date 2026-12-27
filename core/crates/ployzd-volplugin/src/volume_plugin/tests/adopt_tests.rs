use super::harness::BORN;
use super::harness::{set_property, start};
use super::*;

const ROOT: &str = "tank/ployz/data";
const OTHER: &str = "0000000000000000000000000000000000000000000000000000000000000001";

async fn adopt(socket: &Path, origin: &str) -> Value {
    post(
        socket,
        "/Ployz.Volume.Adopt",
        json!({"name": "data", "origin": origin}),
    )
    .await
}

#[tokio::test]
async fn a_legacy_root_takes_the_origin_once_and_keeps_it() {
    let test = test_dir();
    set_property(&test, ROOT, "ployz:seed", "42");
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    assert_eq!(adopt(&socket, BORN).await, json!({"Ok": null}));
    assert_eq!(property(&test, ROOT, "ployz:origin").as_deref(), Some(BORN));
    assert_eq!(adopt(&socket, BORN).await, json!({"Ok": null}));
    assert!(adopt(&socket, OTHER).await.get("Err").is_some());
    assert_eq!(property(&test, ROOT, "ployz:origin").as_deref(), Some(BORN));
    server.abort();
}

#[tokio::test]
async fn a_root_docker_has_not_registered_adopts_nothing() {
    for mark in ["ployz:restored", "ployz:trash-restored"] {
        let test = test_dir();
        set_property(&test, ROOT, mark, "1");
        let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
        let refused = adopt(&socket, BORN).await;
        assert!(refused.get("Err").is_some(), "{mark}: {refused}");
        assert_eq!(property(&test, ROOT, "ployz:origin"), None, "{mark}");
        server.abort();
    }
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root"]);
    assert!(adopt(&socket, BORN).await.get("Err").is_some());
    server.abort();
}

/// The birth of [`ROOT`]'s data, or of other data under its name.
fn birth(nonce: u8) -> Value {
    json!({"namespace": "shop", "name": "data", "made_at": 1000, "nonce": format!("{nonce:032x}")})
}

fn origin(birth: &Value) -> String {
    let birth = serde_json::from_value(birth.clone()).unwrap();
    ployz_core::VolumeOrigin::of(&birth).unwrap().to_string()
}

/// The birth the one listed Volume says it has.
async fn listed(socket: &Path) -> Option<Value> {
    let listed = post(socket, "/Volume.Statuses", json!(null)).await;
    listed["Ok"][0]["Status"].get("birth").cloned()
}

#[tokio::test]
async fn a_root_keeps_and_lists_only_the_birth_its_origin_is_the_digest_of() {
    let keep = async |socket: &Path, birth: &Value| {
        let request = json!({"name": "data", "birth": birth});
        post(socket, "/Ployz.Volume.Birth", request).await
    };
    let test = test_dir();
    set_property(&test, ROOT, "guid", "7");
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    assert!(
        keep(&socket, &birth(1)).await.get("Err").is_some(),
        "data from before births keeps none"
    );
    assert_eq!(listed(&socket).await, None);

    set_property(&test, ROOT, "ployz:origin", &origin(&birth(1)));
    for _ in 0..2 {
        assert_eq!(keep(&socket, &birth(1)).await, json!({"Ok": null}));
    }
    let kept = property(&test, ROOT, "ployz:birth").unwrap();
    assert!(keep(&socket, &birth(2)).await.get("Err").is_some());
    assert_eq!(property(&test, ROOT, "ployz:birth"), Some(kept));
    assert_eq!(listed(&socket).await, Some(birth(1)));

    for forged in [birth(2).to_string(), "{".to_owned()] {
        set_property(&test, ROOT, "ployz:birth", &forged);
        assert_eq!(listed(&socket).await, None, "{forged}");
    }
    server.abort();
}
