//! SetVolumeSize over fake ZFS: `data` holds a 1 GiB bound on its root, or a 3 GiB bound
//! on its mirror slot and its landed copy, and grows in place or shrinks when allowed.

use super::first_pool_tests::start_pool_with_data;
use super::harness::{SLOT, SLOT_FS};
use super::harness::{set_property, start};
use super::*;

const GIB: u64 = 1024 * 1024 * 1024;
const ROOT: &str = "tank/ployz/data";
/// A `tank` twice the size of [`USABLE_POOL`], with room above the 3 GiB slot bound.
const ROOMY_POOL: &str = "tank\t8589934592\t0\t8589934592\tONLINE\toff\n";

/// A mirror slot whose landed copy carries the slot's 3 GiB bound, as a receive or a
/// cut leaves it.
fn mirror(test: &TestDir, pool: &str) -> (PathBuf, tokio::task::JoinHandle<io::Result<()>>) {
    let started = start(test, pool, &["root", "mirror", "mirror-fs"]);
    set_property(test, SLOT_FS, "refquota", "3221225472");
    started
}

fn grow(maximum_bytes: u64) -> Value {
    json!({"name": "data", "maximum_bytes": maximum_bytes})
}

fn shrink(maximum_bytes: u64) -> Value {
    json!({"name": "data", "maximum_bytes": maximum_bytes, "allow_shrink": true})
}

fn refquota_sets(test: &TestDir) -> Vec<String> {
    commands(test)
        .lines()
        .filter(|line| line.starts_with("zfs set refquota="))
        .map(str::to_owned)
        .collect()
}

fn refusal(reply: &Value) -> &str {
    reply
        .pointer("/Err/details/reason")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{reply}"))
}

#[tokio::test]
async fn a_grow_raises_the_bound_and_answers_what_zfs_holds() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    let reply = post(&socket, "/Volume.Size.Set", grow(2 * GIB)).await;
    let listed = post(&socket, "/VolumeDriver.List", json!({})).await;
    server.abort();

    assert_eq!(reply, json!({"Ok": {"bound_bytes": 2 * GIB}}));
    assert_eq!(
        property(&test, "tank/ployz/data", "refquota").as_deref(),
        Some("2147483648")
    );
    assert!(commands(&test).contains("zfs set refquota=2147483648 tank/ployz/data\n"));
    assert_eq!(
        listed.pointer("/Volumes/0/Status/bound_bytes"),
        Some(&json!(2 * GIB))
    );
}

#[tokio::test]
async fn a_grow_on_a_mirror_raises_the_slot_once_and_then_its_copy() {
    let test = test_dir();
    let (socket, server) = mirror(&test, ROOMY_POOL);

    let same = post(&socket, "/Volume.Size.Set", grow(3 * GIB)).await;
    assert_eq!(same, json!({"Ok": {"bound_bytes": 3 * GIB}}));
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));

    let reply = post(&socket, "/Volume.Size.Set", grow(4 * GIB)).await;
    server.abort();

    assert_eq!(reply, json!({"Ok": {"bound_bytes": 4 * GIB}}));
    assert_eq!(
        property(&test, SLOT, "refquota").as_deref(),
        Some("4294967296")
    );
    assert_eq!(
        property(&test, SLOT_FS, "refquota").as_deref(),
        Some("4294967296")
    );
    assert_eq!(
        refquota_sets(&test),
        [
            format!("zfs set refquota=4294967296 {SLOT}"),
            format!("zfs set refquota=4294967296 {SLOT_FS}"),
        ]
    );
}

/// A grow that raised the slot and stopped before its copy leaves the copy behind; the
/// resend finds the slot at the request and raises the copy with nothing more to commit.
#[tokio::test]
async fn a_resend_raises_a_copy_a_grow_left_behind_without_committing_again() {
    let test = test_dir();
    let (socket, server) = mirror(&test, USABLE_POOL);
    set_property(&test, SLOT, "refquota", "4294967296");

    let reply = post(&socket, "/Volume.Size.Set", grow(4 * GIB)).await;
    server.abort();

    assert_eq!(reply, json!({"Ok": {"bound_bytes": 4 * GIB}}));
    assert_eq!(
        property(&test, SLOT_FS, "refquota").as_deref(),
        Some("4294967296")
    );
    assert!(
        !commands(&test).contains(&format!("zfs set refquota=4294967296 {SLOT}\n")),
        "{}",
        commands(&test)
    );
}

/// A pull mark stays on a slot until a later pull settles, and a cut mark on its copy
/// until a pull or a promote clears it; neither says a step is in progress.
#[tokio::test]
async fn a_slot_with_a_leftover_mark_accepts_a_grow() {
    for (dataset, mark, value) in [(SLOT_FS, "ployz:cut", "on"), (SLOT, "ployz:pull", "w-1-1")] {
        let test = test_dir();
        let (socket, server) = mirror(&test, ROOMY_POOL);
        set_property(&test, dataset, mark, value);

        let reply = post(&socket, "/Volume.Size.Set", grow(4 * GIB)).await;
        server.abort();

        assert_eq!(reply, json!({"Ok": {"bound_bytes": 4 * GIB}}), "{mark}");
        assert_eq!(
            property(&test, SLOT, "refquota").as_deref(),
            Some("4294967296"),
            "{mark}"
        );
        assert_eq!(
            property(&test, SLOT_FS, "refquota").as_deref(),
            Some("4294967296"),
            "{mark}"
        );
    }
}

#[tokio::test]
async fn a_bound_already_at_the_request_is_answered_without_a_write() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    let reply = post(&socket, "/Volume.Size.Set", grow(GIB)).await;
    server.abort();

    assert_eq!(reply, json!({"Ok": {"bound_bytes": GIB}}));
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));
}

#[tokio::test]
async fn a_smaller_bound_is_refused_with_the_bound_held() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    let reply = post(&socket, "/Volume.Size.Set", grow(GIB / 2)).await;
    server.abort();

    assert_eq!(refusal(&reply), "shrink");
    assert_eq!(reply.pointer("/Err/code").unwrap(), "conflict");
    assert_eq!(reply.pointer("/Err/details/bound_bytes").unwrap(), GIB);
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));
}

#[tokio::test]
async fn a_volume_held_by_a_run_is_refused_until_the_run_finishes() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "readonly-volume"]);

    let reply = post(&socket, "/Volume.Size.Set", grow(2 * GIB)).await;
    server.abort();

    assert_eq!(refusal(&reply), "switching");
    assert_eq!(reply.pointer("/Err/details/bound_bytes").unwrap(), GIB);
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));
}

#[tokio::test]
async fn an_absent_or_unbounded_volume_is_refused_by_name() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root"]);
    let absent = post(&socket, "/Volume.Size.Set", grow(2 * GIB)).await;
    server.abort();
    assert_eq!(refusal(&absent), "not_found");
    assert_eq!(absent.pointer("/Err/code").unwrap(), "not_found");

    let test = test_dir();
    let (socket, server) = start(&test, "", &[]);
    let no_pool = post(&socket, "/Volume.Size.Set", grow(2 * GIB)).await;
    server.abort();
    assert_eq!(refusal(&no_pool), "not_found");

    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "unbounded-volume"]);
    let unbounded = post(&socket, "/Volume.Size.Set", grow(2 * GIB)).await;
    server.abort();
    assert_eq!(refusal(&unbounded), "not_provisioned");
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));
}

#[tokio::test]
async fn a_grow_the_pool_cannot_hold_is_refused_before_any_write() {
    let test = test_dir();
    let (socket, server) = start_pool_with_data(&test).await;
    fs::write(test.0.join("insufficient"), "").unwrap();

    let reply = post(&socket, "/Volume.Size.Set", grow(3 * GIB)).await;
    server.abort();

    assert_eq!(refusal(&reply), "no_capacity");
    assert_eq!(reply.pointer("/Err/code").unwrap(), "conflict");
    assert_eq!(
        reply.pointer("/Err/details/capacity/code").unwrap(),
        "insufficient_storage"
    );
    assert_eq!(reply.pointer("/Err/details/bound_bytes").unwrap(), GIB);
    assert_eq!(
        fs::read_to_string(test.0.join("volume-bound"))
            .unwrap()
            .trim(),
        "1073741824"
    );
    assert!(
        !commands(&test).contains("zfs set refquota"),
        "{}",
        commands(&test)
    );
}

#[tokio::test]
async fn a_grow_a_fixed_pool_cannot_hold_is_refused_before_any_write() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    let reply = post(&socket, "/Volume.Size.Set", grow(15 * GIB / 4)).await;
    server.abort();

    assert_eq!(refusal(&reply), "no_capacity");
    assert_eq!(reply.pointer("/Err/code").unwrap(), "conflict");
    assert_eq!(
        reply.pointer("/Err/details/capacity/code").unwrap(),
        "pool_cannot_grow"
    );
    assert_eq!(reply.pointer("/Err/details/bound_bytes").unwrap(), GIB);
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));
}

/// `data` holds 2 GiB beside a 1 GiB `sibling` on the fixed 4 GiB Pool, which leaves no
/// room for the sibling to grow until `data` gives some back.
#[tokio::test]
async fn a_shrink_lowers_the_bound_and_releases_it_to_the_pool() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    set_property(&test, ROOT, "refquota", "2147483648");
    set_property(&test, ROOT, "referenced", "0");
    let grow_sibling = json!({"name": "sibling", "maximum_bytes": 2 * GIB});

    let full = post(&socket, "/Volume.Size.Set", grow_sibling.clone()).await;
    assert_eq!(refusal(&full), "no_capacity", "{full}");

    let reply = post(&socket, "/Volume.Size.Set", shrink(GIB)).await;
    assert_eq!(reply, json!({"Ok": {"bound_bytes": GIB}}));
    assert_eq!(
        property(&test, ROOT, "refquota").as_deref(),
        Some("1073741824")
    );

    let grown = post(&socket, "/Volume.Size.Set", grow_sibling).await;
    server.abort();
    assert_eq!(grown, json!({"Ok": {"bound_bytes": 2 * GIB}}));
}

/// 700 MB of snapshots fit half of 2 GiB and not half of 1 GiB, so only the share the
/// larger limit left keeps them once the shrink lands.
#[tokio::test]
async fn a_shrink_lets_go_of_no_snapshot_the_larger_limit_had_room_for() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    set_property(&test, ROOT, "refquota", "2147483648");
    set_property(&test, ROOT, "referenced", "0");
    set_property(&test, ROOT, "usedbysnapshots", "700000000");
    let held = format!(
        "{ROOT}@hourly-2\t3\t1700000002\n{ROOT}@hourly-1\t2\t1700000001\n{ROOT}@asked-d0-web\t1\t1700000000\n"
    );
    let snapshots = test.0.join("props").join(ROOT).join("snapshots");
    fs::write(&snapshots, &held).unwrap();
    let take = json!({"name": "data", "snapshot": null, "keep": []});

    let shrunk = post(&socket, "/Volume.Size.Set", shrink(GIB)).await;
    assert_eq!(shrunk, json!({"Ok": {"bound_bytes": GIB}}));
    let taken = post(&socket, "/Ployz.Snapshot.Take", take).await;
    server.abort();

    assert!(taken.get("Ok").is_some(), "{taken}");
    assert_eq!(fs::read_to_string(&snapshots).unwrap(), held);
}

/// The note another release reads: the larger limit and, unless a person asked, no end to it.
#[tokio::test]
async fn a_shrink_no_person_asked_for_keeps_the_larger_limit_for_snapshots_until_one_does() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    set_property(&test, ROOT, "refquota", "2147483648");
    set_property(&test, ROOT, "referenced", "0");

    post(&socket, "/Volume.Size.Set", shrink(2_000_000_000)).await;
    assert_eq!(
        property(&test, ROOT, "ployz:shrunk").as_deref(),
        Some("2147483648@9223372036854775807")
    );
    let mut signed = shrink(GIB);
    signed["signed"] = json!(true);
    post(&socket, "/Volume.Size.Set", signed).await;
    server.abort();

    let note = property(&test, ROOT, "ployz:shrunk").unwrap();
    let (from, at) = note.split_once('@').unwrap();
    assert_eq!(from, "2147483648");
    assert!(at.parse::<i64>().unwrap() < i64::MAX, "{note}");
}

#[tokio::test]
async fn a_shrink_below_the_floor_is_refused_with_the_floor_and_the_bound_held() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    let reply = post(&socket, "/Volume.Size.Set", shrink(GIB / 2)).await;
    server.abort();

    assert_eq!(refusal(&reply), "below_floor", "{reply}");
    assert_eq!(reply.pointer("/Err/code").unwrap(), "conflict");
    assert_eq!(reply.pointer("/Err/details/bound_bytes").unwrap(), GIB);
    assert_eq!(
        reply.pointer("/Err/details/floor_bytes").unwrap(),
        966_367_642 + 1_000_000_000u64
    );
    assert!(!commands(&test).contains("zfs set "), "{}", commands(&test));
}

#[tokio::test]
async fn a_shrink_of_a_root_held_by_a_run_is_refused_and_writes_nothing() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "readonly-volume"]);

    let reply = post(&socket, "/Volume.Size.Set", shrink(GIB / 2)).await;
    server.abort();

    assert_eq!(refusal(&reply), "switching", "{reply}");
    assert_eq!(reply.pointer("/Err/details/bound_bytes").unwrap(), GIB);
    let log = commands(&test);
    assert!(!log.contains("zfs set "), "{log}");
}

#[tokio::test]
async fn a_shrink_on_a_mirror_lowers_the_copy_then_the_slot_and_a_resend_writes_nothing() {
    let test = test_dir();
    let (socket, server) = mirror(&test, USABLE_POOL);

    let reply = post(&socket, "/Volume.Size.Set", shrink(2 * GIB)).await;
    assert_eq!(reply, json!({"Ok": {"bound_bytes": 2 * GIB}}));
    let lowered = [
        format!("zfs set refquota=2147483648 {SLOT_FS}"),
        format!("zfs set refquota=2147483648 {SLOT}"),
    ];
    assert_eq!(refquota_sets(&test), lowered);

    let again = post(&socket, "/Volume.Size.Set", shrink(2 * GIB)).await;
    server.abort();

    assert_eq!(again, json!({"Ok": {"bound_bytes": 2 * GIB}}));
    assert_eq!(refquota_sets(&test), lowered);
    assert_eq!(
        property(&test, SLOT, "refquota").as_deref(),
        Some("2147483648")
    );
    assert_eq!(
        property(&test, SLOT_FS, "refquota").as_deref(),
        Some("2147483648")
    );
}

#[tokio::test]
async fn a_mirror_shrink_takes_its_floor_from_what_the_copy_references() {
    let test = test_dir();
    let (socket, server) = mirror(&test, USABLE_POOL);
    set_property(&test, SLOT_FS, "referenced", "1900000000");

    let below = post(&socket, "/Volume.Size.Set", shrink(2 * GIB)).await;
    assert_eq!(refusal(&below), "below_floor", "{below}");
    assert_eq!(
        below.pointer("/Err/details/floor_bytes").unwrap(),
        2_900_000_000u64
    );
    assert!(refquota_sets(&test).is_empty());

    let reply = post(&socket, "/Volume.Size.Set", shrink(3_000_000_000)).await;
    server.abort();

    assert_eq!(reply, json!({"Ok": {"bound_bytes": 3_000_000_000u64}}));
    assert_eq!(
        property(&test, SLOT_FS, "refquota").as_deref(),
        Some("3000000000")
    );
}

#[tokio::test]
async fn a_slot_with_no_copy_shrinks_to_the_floor_of_an_empty_volume() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "mirror"]);

    let below = post(&socket, "/Volume.Size.Set", shrink(999_999_999)).await;
    assert_eq!(refusal(&below), "below_floor", "{below}");
    assert_eq!(
        below.pointer("/Err/details/floor_bytes").unwrap(),
        1_000_000_000u64
    );

    let reply = post(&socket, "/Volume.Size.Set", shrink(1_000_000_000)).await;
    server.abort();

    assert_eq!(reply, json!({"Ok": {"bound_bytes": 1_000_000_000u64}}));
    assert_eq!(
        refquota_sets(&test),
        [format!("zfs set refquota=1000000000 {SLOT}")]
    );
}

/// ZFS refuses a `refquota` below what the dataset references, as when a writer races
/// past the floor between the read and the write.
#[tokio::test]
async fn a_shrink_zfs_refuses_is_an_error_and_leaves_the_bound_held() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    set_property(&test, ROOT, "refquota", "2147483648");
    set_property(&test, ROOT, "referenced", "0");
    fs::write(
        test.0.join("props/fail-command"),
        "set refquota=1073741824 tank/ployz/data",
    )
    .unwrap();

    let reply = post(&socket, "/Volume.Size.Set", shrink(GIB)).await;
    let held = post(&socket, "/Volume.Size.Set", grow(2 * GIB)).await;
    server.abort();

    assert_eq!(reply.pointer("/Err/code").unwrap(), "internal", "{reply}");
    assert_eq!(held, json!({"Ok": {"bound_bytes": 2 * GIB}}));
    assert_eq!(
        property(&test, ROOT, "refquota").as_deref(),
        Some("2147483648")
    );
}
