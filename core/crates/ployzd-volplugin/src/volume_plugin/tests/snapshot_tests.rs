//! The hourly pass over fake ZFS: which snapshots a full Pool lets go.

use super::harness::{set_property, start};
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
