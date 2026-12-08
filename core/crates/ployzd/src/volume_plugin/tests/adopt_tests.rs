//! Stamping a birth's origin on data from before births, over fake ZFS.

use super::copy_tests::BORN;
use super::inspect_tests::{set_property, start};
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
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    assert_eq!(adopt(&socket, BORN).await, json!({"Ok": null}));
    assert_eq!(property(&test, ROOT, "ployz:origin").as_deref(), Some(BORN));
    assert_eq!(adopt(&socket, BORN).await, json!({"Ok": null}));
    assert!(adopt(&socket, OTHER).await.get("Err").is_some());
    assert_eq!(property(&test, ROOT, "ployz:origin").as_deref(), Some(BORN));
    server.abort();
}

/// A root whose data came from elsewhere, or isn't settled here yet, is no data from before
/// births that began here, so it adopts nothing.
#[tokio::test]
async fn a_root_whose_data_came_from_elsewhere_adopts_nothing() {
    for mark in [
        "ployz:seed",
        "ployz:arrived",
        "ployz:promote",
        "ployz:restored",
        "ployz:trash-restored",
    ] {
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
