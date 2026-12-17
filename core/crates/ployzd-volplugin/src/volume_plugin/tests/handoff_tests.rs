//! The handoff a pulled copy needs before it becomes the writer: two Machines over the
//! real send server, and one Machine's own claims read from its marks.

use ployz_core::MachineId;

use super::copy_tests::{
    Machine, SLOT, SLOT_FS, guid, machine_b, pair, pull_until_pruned, puller, reason,
    set_snapshots, writable_roots,
};
use super::inspect_tests::set_property;
use super::*;

fn writer(at: &str) -> Value {
    json!({"name": "data", "at": at, "epoch": 1})
}

fn handoff(at: &str, to: &MachineId) -> Value {
    json!({"name": "data", "at": at, "to": to.to_string()})
}

fn machine_c() -> MachineId {
    MachineId::parse("c".repeat(32)).unwrap()
}

fn message(reply: &Value) -> &str {
    reply
        .pointer("/Err/message")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{reply}"))
}

/// A Move up to its last pull: B holds A's cut point, and A's root waits in its slot.
async fn moved(a: &Machine, b: &Machine) -> String {
    let snapshot = json!({"name": "data", "snapshot": "w-1-1"});
    assert!(
        a.call("/Volume.Copy.Snapshot", snapshot)
            .await
            .get("Ok")
            .is_some()
    );
    pull_until_pruned(b, "w-1-1").await;
    let cut = json!({"name": "data", "target": "f-1"});
    let cut = a.call("/Volume.Copy.Cut", cut).await;
    assert_eq!(cut.pointer("/Ok/kind"), Some(&json!("slot")), "{cut}");
    pull_until_pruned(b, "f-1").await;
    guid(&b.copy().await).to_owned()
}

#[tokio::test]
async fn a_pulled_copy_becomes_the_writer_only_once_its_cut_server_hands_it_over() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;
    let snapshot = json!({"name": "data", "snapshot": "w-1-1"});
    assert!(
        a.call("/Volume.Copy.Snapshot", snapshot)
            .await
            .get("Ok")
            .is_some()
    );
    pull_until_pruned(&b, "w-1-1").await;
    let early = guid(&b.copy().await).to_owned();
    let refused = b.call("/Volume.Copy.Writer", writer(&early)).await;
    assert_eq!(reason(&refused), "no_transition", "{refused}");
    assert!(message(&refused).contains("is the writer"), "{refused}");
    assert_eq!(writable_roots(&a, &b).await, 1);

    let cut = json!({"name": "data", "target": "f-1"});
    assert!(a.call("/Volume.Copy.Cut", cut).await.get("Ok").is_some());
    pull_until_pruned(&b, "f-1").await;
    let at = guid(&b.copy().await).to_owned();
    let promoted = b.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(
        promoted.pointer("/Ok/readonly"),
        Some(&json!(false)),
        "{promoted}"
    );
    assert_eq!(
        property(&a.test, SLOT_FS, "ployz:handed"),
        Some(format!("{at}:{}", machine_b()))
    );

    // A never takes back the point it handed over, and hands it to no one else.
    let takeback = a.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(reason(&takeback), "no_transition", "{takeback}");
    assert!(
        message(&takeback).contains("was handed to Server"),
        "{takeback}"
    );
    let third = a
        .call("/Volume.Copy.Handoff", handoff(&at, &machine_c()))
        .await;
    assert_eq!(reason(&third), "no_transition", "{third}");
    assert_eq!(
        a.call("/Volume.Copy.Handoff", handoff(&at, &machine_b()))
            .await,
        json!({"Ok": at})
    );
    assert_eq!(writable_roots(&a, &b).await, 1);
    assert_eq!(b.call("/Volume.Copy.Writer", writer(&at)).await, promoted);
}

/// A handoff recorded before its answer was lost is asked again and holds: the same
/// Server gets the same yes, and any other gets no.
#[tokio::test]
async fn a_lost_answer_is_asked_again_and_a_third_server_is_refused() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;
    let at = moved(&a, &b).await;
    assert_eq!(
        a.call("/Volume.Copy.Handoff", handoff(&at, &machine_b()))
            .await,
        json!({"Ok": at})
    );
    let third = a
        .call("/Volume.Copy.Handoff", handoff(&at, &machine_c()))
        .await;
    assert!(
        message(&third).contains(&machine_b().to_string()),
        "{third}"
    );
    let promoted = b.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(
        promoted.pointer("/Ok/readonly"),
        Some(&json!(false)),
        "{promoted}"
    );
    assert_eq!(writable_roots(&a, &b).await, 1);
}

/// A backward release that resumed the cut copy first wins: the pulled copy is refused.
#[tokio::test]
async fn a_cut_server_that_resumed_first_refuses_the_handoff() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;
    let at = moved(&a, &b).await;
    let resumed = a.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(
        resumed.pointer("/Ok/readonly"),
        Some(&json!(false)),
        "{resumed}"
    );
    let refused = b.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(reason(&refused), "no_transition", "{refused}");
    assert_eq!(b.copy().await.pointer("/Ok/kind"), Some(&json!("slot")));
    assert_eq!(writable_roots(&a, &b).await, 1);
    assert_eq!(property(&a.test, ROOT_OF_A, "ployz:handed"), None);
}

const ROOT_OF_A: &str = "tank/ployz/data";

/// A port nothing answers on.
fn silent() -> u16 {
    std::net::TcpListener::bind("[::1]:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A slot promotes on its own only from a cut or a departure mark naming its newest point,
/// never handed away; every other slot needs its source's answer, which a silent source
/// never gives.
#[tokio::test]
async fn a_slot_promotes_on_its_own_only_from_a_mark_naming_its_point() {
    let b = machine_b().to_string();
    let handed = format!("13:{b}");
    let old_handoff = format!("9:{b}");
    let cases: &[(&[(&str, &str, &str)], &[(&str, u64)], bool)] = &[
        (&[], &[("f-1", 13)], false),
        (
            &[(SLOT_FS, "ployz:pulled-from", "::1")],
            &[("f-1", 13)],
            false,
        ),
        (&[(SLOT_FS, "ployz:cut", "on")], &[("f-1", 13)], false),
        (&[(SLOT_FS, "ployz:cut", "12")], &[("f-1", 13)], false),
        (&[(SLOT_FS, "ployz:cut", "13")], &[("f-1", 13)], true),
        (&[(SLOT_FS, "ployz:frozen", "13")], &[("dep-100", 13)], true),
        (
            &[(SLOT_FS, "ployz:departed", "13")],
            &[("dep-100", 13)],
            true,
        ),
        (&[], &[("dep-100", 13)], false),
        (&[(SLOT_FS, "ployz:epoch", "3")], &[("f-1", 13)], false),
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT_FS, "ployz:pulled", "13"),
            ],
            &[("f-1", 13)],
            false,
        ),
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT_FS, "ployz:handed", &handed),
            ],
            &[("f-1", 13)],
            false,
        ),
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT_FS, "ployz:handed", &old_handoff),
            ],
            &[("f-1", 13)],
            true,
        ),
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT_FS, "ployz:handed", "on"),
            ],
            &[("f-1", 13)],
            false,
        ),
        // A reverse pull landed over an old cut and stopped before its mark: the receive
        // is still in `ployz:pull`, and the cut names the old point.
        (
            &[(SLOT_FS, "ployz:cut", "11"), (SLOT, "ployz:pull", "w-1-2")],
            &[("w-1-2", 13), ("f-1", 11)],
            false,
        ),
        (
            &[(SLOT_FS, "ployz:cut", "13"), (SLOT, "ployz:pull", "w-1-2")],
            &[("w-1-2", 13)],
            false,
        ),
    ];
    for (marks, snapshots, promotes) in cases {
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], silent());
        set_snapshots(&test, SLOT_FS, snapshots);
        for (dataset, mark, value) in *marks {
            set_property(&test, dataset, mark, value);
        }
        let reply = post(&socket, "/Volume.Copy.Writer", writer("13")).await;
        if *promotes {
            assert_eq!(
                reply.pointer("/Ok/kind"),
                Some(&json!("root")),
                "{marks:?}: {reply}"
            );
        } else {
            assert_eq!(reason(&reply), "no_transition", "{marks:?}: {reply}");
            assert!(test.0.join("mirror-fs").exists(), "{marks:?}");
            assert_eq!(
                property(&test, SLOT_FS, "ployz:epoch").as_deref(),
                marks
                    .iter()
                    .find(|(_, mark, _)| *mark == "ployz:epoch")
                    .map(|(_, _, value)| *value),
                "{marks:?}"
            );
        }
        server.abort();
    }
}

/// The Server holding the cut copy hands over only that very point, only while it has no
/// root and no backup restore owns the slot, and only when its own mark names the point.
#[tokio::test]
async fn a_handoff_is_refused_for_any_point_this_server_did_not_cut() {
    let b = machine_b();
    for (marks, snapshots, at, granted) in [
        (
            &[(SLOT_FS, "ployz:cut", "13")][..],
            &[("f-1", 13)][..],
            "13",
            true,
        ),
        (
            &[(SLOT_FS, "ployz:cut", "13")][..],
            &[("f-1", 13)][..],
            "12",
            false,
        ),
        (
            &[(SLOT_FS, "ployz:cut", "on")][..],
            &[("f-1", 13)][..],
            "13",
            false,
        ),
        (
            &[(SLOT_FS, "ployz:pulled", "13")][..],
            &[("f-1", 13)][..],
            "13",
            false,
        ),
        (&[][..], &[("f-1", 13)][..], "13", false),
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT, "ployz:backup-restore", "step"),
            ][..],
            &[("f-1", 13)][..],
            "13",
            false,
        ),
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT, "ployz:mirror-home", "fd00::1"),
            ][..],
            &[("f-1", 13)][..],
            "13",
            false,
        ),
    ] {
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], silent());
        set_snapshots(&test, SLOT_FS, snapshots);
        for (dataset, mark, value) in marks {
            set_property(&test, dataset, mark, value);
        }
        let reply = post(&socket, "/Volume.Copy.Handoff", handoff(at, &b)).await;
        if granted {
            assert_eq!(reply, json!({"Ok": at}), "{marks:?}");
            assert_eq!(
                property(&test, SLOT_FS, "ployz:handed"),
                Some(format!("{at}:{b}"))
            );
        } else {
            assert!(reply.get("Err").is_some(), "{marks:?}: {reply}");
            assert_eq!(property(&test, SLOT_FS, "ployz:handed"), None, "{marks:?}");
        }
        server.abort();
    }

    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "volume", "mounted"], silent());
    set_snapshots(&test, ROOT_OF_A, &[("f-1", 13)]);
    let reply = post(&socket, "/Volume.Copy.Handoff", handoff("13", &b)).await;
    assert!(message(&reply).contains("is the writer"), "{reply}");
    server.abort();
}
