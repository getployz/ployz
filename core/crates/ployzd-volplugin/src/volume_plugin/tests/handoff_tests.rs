//! The handoff a pulled copy needs before it becomes the writer: two Machines over the
//! real send server, and one Machine's own claims read from its marks.

use std::sync::{Arc, Mutex};

use ployz_core::MachineId;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::copy_tests::{
    Machine, SLOT, SLOT_FS, guid, landing, machine_b, pair, pair_via, pull_until_pruned, puller,
    reason, set_snapshots, writable_roots,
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

/// A refusal that is no answer about the point: no structured reason, so Cloud asks again.
fn unanswered(reply: &Value) {
    assert_eq!(
        reply.pointer("/Err/code"),
        Some(&json!("unavailable")),
        "{reply}"
    );
    assert_eq!(reply.pointer("/Err/details/reason"), None, "{reply}");
    assert!(!message(reply).contains("::1"), "{reply}");
}

/// What the relay between B and A's send port does with the next ask.
#[derive(Clone)]
enum Relay {
    /// Passes every byte both ways.
    Pass,
    /// Passes the ask to A, waits for A to start its answer, then hangs up on B.
    Lose,
    /// Answers B with these raw bytes, never asking A.
    Answer(String),
}

/// The whole HTTP request a client sent, read up to its body's `content-length`.
async fn read_request(client: &mut TcpStream) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let read = client.read(&mut buffer).await.unwrap();
        assert!(read > 0, "the ask ended early");
        request.extend_from_slice(buffer.get(..read).unwrap());
        let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(request.get(..end).unwrap()).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map_or(0, |value| value.trim().parse::<usize>().unwrap());
        if request.len() >= end + 4 + length {
            return request;
        }
    }
}

async fn relay(listener: TcpListener, to: u16, mode: Arc<Mutex<Relay>>) {
    loop {
        let (mut client, _) = listener.accept().await.unwrap();
        let mode = mode.lock().unwrap().clone();
        tokio::spawn(async move {
            let server = || TcpStream::connect(("::1", to));
            match mode {
                Relay::Pass => {
                    let mut server = server().await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                }
                Relay::Lose => {
                    let request = read_request(&mut client).await;
                    let mut server = server().await.unwrap();
                    server.write_all(&request).await.unwrap();
                    let _ = server.read(&mut [0; 1]).await.unwrap();
                }
                Relay::Answer(raw) => {
                    read_request(&mut client).await;
                    client.write_all(raw.as_bytes()).await.unwrap();
                    client.shutdown().await.unwrap();
                }
            }
        });
    }
}

/// A relay on its own port, in front of `to` once it is known.
async fn relay_port() -> (TcpListener, u16) {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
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
    assert!(
        message(&refused).contains("refused to hand over"),
        "{refused}"
    );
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

/// A recorded handoff whose answer never reached B leaves B a Mirror with an error Cloud
/// retries, not a refusal that ends the run. A keeps the point for B alone, and B's same
/// ask, once answered, promotes it.
#[tokio::test]
async fn a_lost_answer_leaves_the_copy_to_the_same_ask_again() {
    let (listener, port) = relay_port().await;
    let (a, b, a_port) = pair_via(&["root", "volume", "mounted"], &["root"], Some(port)).await;
    let mode = Arc::new(Mutex::new(Relay::Pass));
    tokio::spawn(relay(listener, a_port, mode.clone()));
    let at = moved(&a, &b).await;

    *mode.lock().unwrap() = Relay::Lose;
    for _ in 0..2 {
        unanswered(&b.call("/Volume.Copy.Writer", writer(&at)).await);
        assert_eq!(b.copy().await.pointer("/Ok/kind"), Some(&json!("slot")));
    }
    assert_eq!(
        property(&a.test, SLOT_FS, "ployz:handed"),
        Some(format!("{at}:{}", machine_b()))
    );
    assert_eq!(writable_roots(&a, &b).await, 0);
    let takeback = a.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(reason(&takeback), "no_transition", "{takeback}");
    assert!(!message(&takeback).contains("next release"), "{takeback}");
    let third = a
        .call("/Volume.Copy.Handoff", handoff(&at, &machine_c()))
        .await;
    assert_eq!(reason(&third), "no_transition", "{third}");

    *mode.lock().unwrap() = Relay::Pass;
    let promoted = b.call("/Volume.Copy.Writer", writer(&at)).await;
    assert_eq!(
        promoted.pointer("/Ok/readonly"),
        Some(&json!(false)),
        "{promoted}"
    );
    assert_eq!(writable_roots(&a, &b).await, 1);
}

/// Only an echo of the ask hands the point over, and only a known reason refuses it. Any
/// other answer is no answer, and no byte of it reaches the error.
#[tokio::test]
async fn only_a_known_refusal_ends_the_ask() {
    let echo = r#"{"name":"data","at":"13"}"#;
    let reply = |status: &str, body: &str| {
        format!(
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let cut = "HTTP/1.1 200 OK\r\ncontent-length: 400\r\n\r\n{\"name\"".to_owned();
    let long = " ".repeat(5000);
    for (raw, outcome) in [
        (reply("200 OK", echo), Some("root")),
        (reply("200 OK", r#"{"name":"data","at":"12"}"#), None),
        (reply("200 OK", "{}"), None),
        (cut, None),
        (reply("200 OK", &long), None),
        (reply("503 Service Unavailable", ""), None),
        (reply("403 Forbidden", ""), None),
        (reply("409 Conflict", "fd00::9 refused"), None),
        (reply("409 Conflict", r#""docker_unavailable""#), None),
        (
            reply("409 Conflict", r#""no_transition""#),
            Some("no_transition"),
        ),
        (reply("409 Conflict", r#""busy""#), Some("busy")),
    ] {
        let (listener, port) = relay_port().await;
        tokio::spawn(relay(
            listener,
            0,
            Arc::new(Mutex::new(Relay::Answer(raw.clone()))),
        ));
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], port);
        set_snapshots(&test, SLOT_FS, &[("f-1", 13)]);
        set_property(&test, SLOT_FS, "ployz:pulled-from", "::1");
        let answer = post(&socket, "/Volume.Copy.Writer", writer("13")).await;
        match outcome {
            Some("root") => assert_eq!(
                answer.pointer("/Ok/kind"),
                Some(&json!("root")),
                "{raw}: {answer}"
            ),
            Some(refusal) => {
                assert_eq!(reason(&answer), refusal, "{raw}: {answer}");
                assert!(!message(&answer).contains("::"), "{answer}");
            }
            None => unanswered(&answer),
        }
        if outcome != Some("root") {
            assert!(test.0.join("mirror-fs").exists(), "{raw}");
        }
        server.abort();
    }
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

/// `(dataset, mark, value)` set before a case runs.
type Marks<'a> = &'a [(&'a str, &'a str, &'a str)];
/// `(name, guid)` of each snapshot on the slot.
type Snapshots<'a> = &'a [(&'a str, u64)];

/// A slot promotes on its own only from a cut or a departure mark naming its newest point,
/// never handed away; every other slot needs its source's answer, which a silent source
/// never gives.
#[tokio::test]
async fn a_slot_promotes_on_its_own_only_from_a_mark_naming_its_point() {
    let b = machine_b().to_string();
    let handed = format!("13:{b}");
    let old_handoff = format!("9:{b}");
    let signed_handoff = format!("+9:{b}");
    let cases: &[(Marks, Snapshots, bool)] = &[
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
        // Only the bytes a handoff mark is written as: an old point spelled any other way
        // is unreadable, not old.
        (
            &[
                (SLOT_FS, "ployz:cut", "13"),
                (SLOT_FS, "ployz:handed", &signed_handoff),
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
            if marks
                .iter()
                .any(|(_, mark, _)| *mark == "ployz:pulled-from")
            {
                unanswered(&reply);
            } else {
                assert_eq!(reason(&reply), "no_transition", "{marks:?}: {reply}");
            }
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

/// A Baton pass leaves the old holder's root read-only, its point gone to the Baton's new
/// holder. A departure after that keeps the bytes but claims no point: no third Server is
/// handed the departure's snapshot, and the old holder never takes it back. That holds for
/// a root a Baton landing made and passed back before Docker ever registered it, whose
/// promote and seed marks still stand. A root no pass fenced departs as its writer's own,
/// and a third Server takes it over.
#[tokio::test]
async fn a_departure_claims_no_point_of_a_root_a_pass_left_read_only() {
    let fence = json!({"name": "data", "readonly": true});
    for landed in [false, true] {
        for (passed, departure) in [
            (true, "/Storage.Demote"),
            (true, "/Storage.Seal"),
            (false, "/Storage.Demote"),
            (false, "/Storage.Seal"),
        ] {
            departs(landed, passed, departure, &fence).await;
        }
    }
}

async fn departs(landed: bool, passed: bool, departure: &str, fence: &Value) {
    let case = format!("landed {landed}, passed {passed}, {departure}");
    let (a, b) = if landed {
        let (a, b) = pair(&["root", "mirror", "mirror-fs"], &["root"]).await;
        set_snapshots(&a.test, SLOT_FS, &[("w-1-1", 11)]);
        set_property(&a.test, SLOT, "ployz:mirror-request", "request-1");
        set_property(&a.test, SLOT, "ployz:mirror-home", "::1");
        let land = a.call("/Ployz.Mirror.Land", landing("11")).await;
        assert_eq!(land, json!({"Ok": null}), "{case}");
        assert_eq!(
            property(&a.test, ROOT_OF_A, "ployz:promote").as_deref(),
            Some("on"),
            "{case}: Docker never registered the landed root"
        );
        (a, b)
    } else {
        pair(&["root", "volume", "mounted"], &["root"]).await
    };
    if passed {
        let fenced = a.call("/Ployz.Volume.Readonly", fence.clone()).await;
        assert_eq!(fenced, json!({"Ok": null}), "{case}");
    }
    let departed = a.call(departure, json!(null)).await;
    assert_eq!(
        departed.pointer("/Ok/demoted"),
        Some(&json!(["data"])),
        "{case}: {departed}"
    );
    let parked = a.copy().await;
    let point = parked
        .pointer("/Ok/newest/name")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{case}: {parked}"))
        .to_owned();
    assert!(point.starts_with("dep-"), "{case}: {parked}");
    pull_until_pruned(&b, &point).await;
    let at = guid(&b.copy().await).to_owned();
    assert_eq!(at, guid(&parked), "{case}");

    let promoted = b.call("/Volume.Copy.Writer", writer(&at)).await;
    if passed {
        assert!(promoted.get("Err").is_some(), "{case}: {promoted}");
        assert_eq!(reason(&promoted), "no_transition", "{case}: {promoted}");
        assert!(
            message(&promoted).contains("refused to hand over"),
            "{case}: {promoted}"
        );
        let refused = a
            .call("/Volume.Copy.Handoff", handoff(&at, &machine_c()))
            .await;
        assert!(
            message(&refused).contains("not cut or parked"),
            "{case}: {refused}"
        );
        let takeback = a.call("/Volume.Copy.Writer", writer(&at)).await;
        assert_eq!(reason(&takeback), "no_transition", "{case}: {takeback}");
        assert_eq!(property(&a.test, SLOT_FS, "ployz:handed"), None, "{case}");
        assert_eq!(writable_roots(&a, &b).await, 0, "{case}");
        assert!(
            a.test.0.join("mirror-fs").exists(),
            "{case}: the bytes stay"
        );
    } else {
        assert_eq!(
            promoted.pointer("/Ok/readonly"),
            Some(&json!(false)),
            "{case}: {promoted}"
        );
        assert_eq!(
            property(&a.test, SLOT_FS, "ployz:handed"),
            Some(format!("{at}:{}", machine_b())),
            "{case}"
        );
        assert_eq!(writable_roots(&a, &b).await, 1, "{case}");
    }
}
