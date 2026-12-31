//! The hourly pass over fake ZFS: which snapshots a full Pool lets go.

use super::harness::{set_property, set_snapshots, start};
use super::*;

const MIB: u64 = 1024 * 1024;
const DATA: &str = "tank/ployz/data";
const SIBLING: &str = "tank/ployz/sibling";

/// `data` and `sibling`, 1 GiB bounds with 900 MiB of data each, whose snapshots hold
/// `each` MiB apiece, on a 4 GiB Pool with `trash` MiB more in it.
fn volumes(test: &TestDir, each: u64, trash: u64) {
    let mut used = trash;
    for (dataset, snapshots) in [
        (
            DATA,
            [("hourly-9", 9), ("hourly-3", 3), ("asked-d1-web", 1)],
        ),
        (
            SIBLING,
            [("hourly-8", 8), ("manual-a", 7), ("pass-ab-2", 2)],
        ),
    ] {
        let count = snapshots.len() as u64;
        let lines: String = snapshots
            .iter()
            .map(|(name, at)| format!("{dataset}@{name}\t{at}\t{}\n", 1_700_000_000 + at))
            .collect();
        for (property, mib) in [
            ("usedbysnapshots", count * each),
            ("each-snapshot", each),
            ("usedbydataset", 900),
            ("referenced", 900),
            ("used", 900 + count * each),
        ] {
            set_property(test, dataset, property, &(mib * MIB).to_string());
        }
        fs::write(test.0.join("props").join(dataset).join("snapshots"), lines).unwrap();
        used += 900 + count * each;
        let newest = snapshots[0].0;
        set_property(test, dataset, &format!("written@{newest}"), "0");
    }
    set_property(
        test,
        "tank/ployz",
        "used",
        &((used - trash) * MIB).to_string(),
    );
    let (size, used) = (4096 * MIB, used * MIB);
    fs::write(
        test.0.join("props/pools"),
        format!("tank\t{size}\t{used}\t{}\tONLINE\toff\n", size - used),
    )
    .unwrap();
}

async fn tick(socket: &Path) -> Vec<String> {
    let hour = json!({"hour": "2026122304"});
    let ticked = post(socket, "/Ployz.Snapshot.Tick", hour).await;
    serde_json::from_value(ticked.pointer("/Ok/pruned").expect("a pass").clone()).unwrap()
}

async fn pruned(each: u64, trash: u64) -> Vec<String> {
    let test = test_dir();
    volumes(&test, each, trash);
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    let pruned = tick(&socket).await;
    server.abort();
    pruned
}

#[tokio::test]
async fn a_full_pool_lets_its_newest_snapshots_go_only_until_live_volumes_have_their_room() {
    let nothing: [String; 0] = [];
    assert_eq!(pruned(50, 1480).await, nothing, "2 GiB of limits still fit");
    assert_eq!(pruned(100, 1250).await, [format!("{DATA}@hourly-3")]);
    let mut rest = vec![
        format!("{DATA}@hourly-3"),
        format!("{SIBLING}@pass-ab-2"),
        format!("{DATA}@asked-d1-web"),
    ];
    assert_eq!(
        pruned(50, 1850).await,
        rest,
        "the newest and a person's own stay"
    );
    rest.push(format!("{DATA}@hourly-9"));
    assert_eq!(
        pruned(50, 1980).await,
        rest,
        "over 95% those go too, one at a time"
    );
    let once = ["data@hourly-3", "sibling@pass-ab-2", "data@asked-d1-web"];
    assert_eq!(
        pruned(200, 1000).await,
        once.map(|name| format!("tank/ployz/{name}")),
        "each is over half its limit, and the room that frees counts once"
    );
}

/// A point a copy left goes before anything else, on any Volume, once nothing reads it: a
/// landed root still being registered keeps the one its landing is judged by.
#[tokio::test]
async fn a_pressed_pool_lets_a_leftover_point_go_first_unless_its_volume_is_still_landing() {
    for landing in [false, true] {
        let test = test_dir();
        volumes(&test, 50, 1980);
        let snapshots = test.0.join("props").join(SIBLING).join("snapshots");
        let leftover = format!("{SIBLING}@w-0-4");
        let listed = fs::read_to_string(&snapshots).unwrap();
        fs::write(&snapshots, format!("{listed}{leftover}\t4\t1700000001\n")).unwrap();
        if landing {
            set_property(&test, SIBLING, "ployz:restored", "on");
        }
        let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
        let pruned = tick(&socket).await;
        server.abort();
        assert_eq!(pruned.first() == Some(&leftover), !landing, "{pruned:?}");
        assert_eq!(pruned.contains(&leftover), !landing, "{pruned:?}");
    }
}

/// A full Pool spends the points Mirrors hold before a Volume's newest snapshot and one a
/// person took, and the Mirror is still known by its bookmark, so its next pull goes on.
#[tokio::test]
async fn a_full_pool_lets_a_mirrors_points_go_first_and_still_knows_the_mirror() {
    for room in [true, false] {
        let test = test_dir();
        let tag = "ployz-mirror:7:0123456789abcdef0123456789abcdef";
        let point = format!("{SIBLING}@w-0-5");
        volumes(&test, 50, 1980);
        let sibling = test.0.join("props").join(SIBLING);
        let snapshots = fs::read_to_string(sibling.join("snapshots")).unwrap();
        let with_point = format!("{point}\t41\t1700000010\n{snapshots}");
        fs::write(sibling.join("snapshots"), with_point).unwrap();
        fs::write(sibling.join("holds"), format!("{point}\t{tag}\n")).unwrap();
        set_property(&test, SIBLING, "written@w-0-5", "0");
        if !room {
            fs::write(test.0.join("props/no-room"), "").unwrap();
        }
        let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);

        let pruned = tick(&socket).await;

        let first = ["data@hourly-3", "sibling@pass-ab-2", "data@asked-d1-web"];
        let mut expected: Vec<String> = first.map(|name| format!("tank/ployz/{name}")).into();
        expected.push(point);
        assert_eq!(pruned, expected);
        let held = post(&socket, "/Ployz.Mirror.Holds", json!({"name": "sibling"})).await;
        let known = held.pointer("/Ok/0/tag").and_then(Value::as_str);
        assert_eq!(known, Some(tag), "{held}");
        let points = held.pointer("/Ok/0/snapshots").and_then(Value::as_array);
        assert_eq!(points.map(Vec::len), Some(usize::from(!room)), "{held}");
        if !room {
            server.abort();
            continue;
        }
        let landed = json!({"name": "w-0-5", "guid": "41", "created_unix_seconds": 1_700_000_010});
        let bookmarks = || fs::read_to_string(sibling.join("bookmarks")).unwrap();
        for (keep, left) in [
            (json!([landed]), format!("{SIBLING}#{tag}:41\n")),
            (json!([]), String::new()),
        ] {
            let hold = json!({"name": "sibling", "tag": tag, "keep": keep});
            let answer = post(&socket, "/Ployz.Mirror.Hold", hold).await;
            assert!(answer.get("Err").is_none(), "{answer}");
            assert_eq!(bookmarks(), left, "only a stopped Mirror's bookmark goes");
        }
        server.abort();
    }
}

#[tokio::test]
async fn a_pass_with_room_deletes_a_hundred_expired_snapshots_and_leaves_the_rest_to_the_next() {
    let test = test_dir();
    volumes(&test, 0, 0);
    for dataset in [DATA, SIBLING] {
        let lines: String = (0..84)
            .rev()
            .map(|at| format!("{dataset}@hourly-{at}\t{at}\t{}\n", 1_700_000_000 + at))
            .collect();
        fs::write(test.0.join("props").join(dataset).join("snapshots"), lines).unwrap();
        set_property(&test, dataset, "written@hourly-83", "0");
    }
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    let passes = [
        tick(&socket).await.len(),
        tick(&socket).await.len(),
        tick(&socket).await.len(),
    ];
    server.abort();
    assert_eq!(passes, [100, 20, 0]);
}

#[tokio::test]
async fn a_write_zfs_has_not_committed_yet_still_counts_as_written_since_a_backup() {
    let test = test_dir();
    set_snapshots(&test, DATA, &[("backup-7", 5)]);
    set_property(&test, DATA, "written@backup-7", "0");
    set_property(
        &test,
        &format!("unsynced/{DATA}"),
        "written@backup-7",
        "4096",
    );
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);

    let points = json!({"name": "data", "points": [{"upload": 7, "guid": 5}]});
    let since = post(&socket, "/Ployz.Backup.Since", points).await;
    server.abort();

    assert_eq!(since, json!({"Ok": {"since": ["written"]}}));
}
