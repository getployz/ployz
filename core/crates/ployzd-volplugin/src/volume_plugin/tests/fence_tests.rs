//! A fence names the one Server a Volume moves to: it stamps that Server on the root and
//! renames the root out of Docker's reach in one step, answers a resend for that Server
//! the same, and refuses every other Server and a fenced copy that names none. The fenced
//! copy still serves the final pull.

use super::harness::{set_property, set_snapshots, start};
use super::*;

const ROOT: &str = "tank/ployz/data";
const FENCED: &str = "tank/ployz-fenced/data";
const B: &str = "22222222222222222222222222222222";
const C: &str = "33333333333333333333333333333333";

async fn fence(socket: &Path, to: &str) -> Value {
    post(
        socket,
        "/Ployz.Volume.Fence",
        json!({"name": "data", "to": to}),
    )
    .await
}

fn refusal(reply: &Value) -> String {
    reply
        .pointer("/Err/message")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("a refusal: {reply}"))
        .to_owned()
}

// Catches a fence that leaves the writer root where Docker mounts it, or a fenced copy that
// doesn't say which Server it was fenced for, so a later fence for another Server can't
// tell it apart from its own resend.
#[tokio::test]
async fn a_fence_stamps_its_destination_and_moves_the_root_out_of_reach() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "mounted"]);

    assert_eq!(fence(&socket, B).await, json!({"Ok": null}));

    assert!(!test.0.join("volume").exists(), "the writer root is gone");
    assert!(test.0.join("fenced").exists(), "the copy sits fenced");
    assert_eq!(
        property(&test, FENCED, "ployz:fenced-for").as_deref(),
        Some(B)
    );
    let log = commands(&test);
    let stamped = log.find(&format!("zfs set ployz:fenced-for={B} {ROOT}"));
    let renamed = log.find(&format!("zfs rename {ROOT} {FENCED}"));
    assert!(
        matches!((stamped, renamed), (Some(stamped), Some(renamed)) if stamped < renamed),
        "stamped before the rename: {log}"
    );
    server.abort();
}

// Catches a retried Move that fails on its own earlier fence: a Deploy that died after A
// fenced for B must finish when it runs again.
#[tokio::test]
async fn a_resent_fence_for_the_same_server_answers_the_fence_already_made() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    assert_eq!(fence(&socket, B).await, json!({"Ok": null}));
    assert_eq!(fence(&socket, B).await, json!({"Ok": null}));

    assert_eq!(
        commands(&test).matches("zfs rename").count(),
        1,
        "{}",
        commands(&test)
    );
    server.abort();
}

// Catches two Moves of one Volume that both get a fence: the second Server would land the
// same data beside the first and both would write it.
#[tokio::test]
async fn a_fence_for_another_server_is_refused_and_names_the_server_it_is_fenced_for() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    assert_eq!(fence(&socket, B).await, json!({"Ok": null}));

    let reply = fence(&socket, C).await;

    let message = refusal(&reply);
    assert!(message.contains(B), "{message}");
    assert_eq!(
        reply.pointer("/Err/details/reason"),
        Some(&json!("precondition")),
        "{reply}"
    );
    assert_eq!(
        property(&test, FENCED, "ployz:fenced-for").as_deref(),
        Some(B)
    );
    server.abort();
}

// Catches a fenced copy with no destination, as a departure leaves one, being handed to
// whichever Move asks first.
#[tokio::test]
async fn a_fenced_copy_that_names_no_destination_moves_nowhere() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "fenced-root", "fenced"]);

    let message = refusal(&fence(&socket, B).await);

    assert!(message.contains("no named move"), "{message}");
    assert!(!commands(&test).contains("zfs set"), "{}", commands(&test));
    server.abort();
}

// Catches the final pull failing once the copy is fenced: the point and the send must come
// from the fenced dataset, or a fenced Move can never finish.
#[tokio::test]
async fn the_final_point_is_taken_and_sent_from_the_fenced_copy() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "fenced-root", "fenced"]);
    set_property(&test, FENCED, "ployz:fenced-for", B);
    set_property(&test, FENCED, "written@w-0-1", "0");
    set_snapshots(&test, FENCED, &[("w-0-1", 41)]);

    let point = post(
        &socket,
        "/Ployz.Mirror.Point",
        json!({"name": "data", "tag": format!("ployz-mirror:7:{B}")}),
    )
    .await;
    assert!(point.get("Ok").is_some(), "{point}");
    let sent = post(
        &socket,
        "/Volume.SendPoint",
        json!({"name": "data", "target": "w-0-1"}),
    )
    .await;

    assert_eq!(sent.pointer("/Ok/dataset"), Some(&json!(FENCED)), "{sent}");
    server.abort();
}

// Catches Docker making a fresh empty root under a fenced Volume's name, as a restart
// policy on the old Server would: that root is a second writer of the moved Volume.
#[tokio::test]
async fn docker_cannot_make_a_fenced_volume_again() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "fenced-root", "fenced"]);
    set_property(&test, FENCED, "ployz:fenced-for", B);

    let reply = post(
        &socket,
        "/VolumeDriver.Create",
        json!({"Name": "data", "Opts": {"size": "1g"}}),
    )
    .await;

    let error = reply.get("Err").and_then(Value::as_str).unwrap();
    assert!(error.contains("fenced"), "{error}");
    assert!(!test.0.join("volume").exists());
    server.abort();
}

// Catches a fence that renames the root while a Container another deploy started since the
// daemon's check still writes it: that Container would go on writing beside the Move's
// destination.
#[tokio::test]
async fn a_fence_is_refused_while_a_container_runs_with_the_volume() {
    let test = test_dir();
    for marker in ["root", "volume", "mounted"] {
        fs::write(test.0.join(marker), "").unwrap();
    }
    let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
    let mut storage = VolumeStorage::with_programs(zpool, zfs);
    let running = super::super::holders::Holders::none();
    running.set(Ok(vec![super::super::holders::Holder {
        busy: true,
        origins: None,
    }]));
    storage.holders = running;
    let socket = test.0.join("plugin.sock");
    let server = tokio::spawn(serve(UnixListener::bind(&socket).unwrap(), storage));

    let reply = fence(&socket, B).await;

    assert_eq!(
        reply.pointer("/Err/details/reason"),
        Some(&json!("busy")),
        "{reply}"
    );
    assert!(test.0.join("volume").exists(), "A still writes its root");
    assert!(
        !commands(&test).contains("zfs rename"),
        "{}",
        commands(&test)
    );
    assert!(!commands(&test).contains("zfs set"), "{}", commands(&test));
    server.abort();
}
