//! A copy goes under a name only when every Container that mounts the name, running or
//! stopped, expects the origin it carries, and only while Docker can say which those are.

use ployz_core::{DockerVolumeName, VolumeOrigin};

use super::super::holders::{Holder, Holders};
use super::harness::set_property;
use super::harness::{BORN, granting, poll};
use super::*;

const ROOT: &str = "tank/ployz/data";

/// A plugin over fake ZFS whose Docker lists `holders` for every name.
fn start_holding(
    test: &TestDir,
    markers: &[&str],
    holders: std::result::Result<Vec<Holder>, String>,
) -> PathBuf {
    let fixed = Holders::none();
    fixed.set(holders);
    start_listing(test, markers, fixed)
}

/// A plugin over fake ZFS that lists Containers from `holders`.
fn start_listing(test: &TestDir, markers: &[&str], holders: Holders) -> PathBuf {
    for marker in markers {
        fs::write(test.0.join(marker), "").unwrap();
    }
    let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
    let mut storage = VolumeStorage::with_programs(zpool, zfs);
    storage.holders = holders;
    storage.send_port = granting();
    let socket = test.0.join("plugin.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    tokio::spawn(serve(listener, storage));
    socket
}

/// A Container whose label says `name` expects `origin`; `None` is one from before labels.
fn holder(name: &str, origin: Option<&str>) -> Holder {
    Holder {
        busy: false,
        origins: origin.map(|origin| format!(r#"{{"{name}":"{origin}"}}"#)),
    }
}

fn legacy(name: &str) -> String {
    VolumeOrigin::legacy(&DockerVolumeName::parse(name).unwrap()).to_string()
}

/// A Container already mounts the Seed's new name and expects other data, so the seeded
/// copy stays in its slot.
#[tokio::test]
async fn a_seed_landing_under_a_holder_expecting_other_data_is_refused() {
    let test = test_dir();
    let socket = start_holding(
        &test,
        &["root", "volume"],
        Ok(vec![holder("seed", Some(BORN))]),
    );
    set_property(
        &test,
        ROOT,
        "snapshots",
        "tank/ployz/data@w-1-1\t77\t1700000000",
    );

    let request = json!({"name": "data", "into": "seed", "guid": "77"});
    let refused = poll(async || {
        let reply = post(&socket, "/Volume.Seed", request.clone()).await;
        reply.get("Err").is_some().then_some(reply)
    })
    .await
    .expect("the landing was never refused");
    assert_eq!(
        refused.pointer("/Err/details/reason"),
        Some(&json!("foreign")),
        "{refused}"
    );
    assert!(!test.0.join("seed-volume").exists(), "no root of seed");
    assert!(
        test.0.join("seed-slot").exists(),
        "the copy stays in its slot"
    );
}

async fn create(socket: &Path, origin: Option<&str>) -> String {
    let mut options = serde_json::Map::from_iter([("size".to_owned(), json!("1g"))]);
    if let Some(origin) = origin {
        options.insert(
            ployz_core::PROVISIONED_ORIGIN_OPTION.to_owned(),
            json!(origin),
        );
    }
    let reply = post(
        socket,
        "/VolumeDriver.Create",
        json!({"Name": "data", "Opts": options}),
    )
    .await;
    reply
        .get("Err")
        .and_then(Value::as_str)
        .expect("Create answers Err")
        .to_owned()
}

/// A Container kept from an earlier Volume `data` still mounts the name after its copy was
/// forgotten. A fresh root of other data under the name would open to it on its next
/// start, so none is made: not a born root under an unlabelled Container, and not a
/// Legacy or other born root under a born one.
#[tokio::test]
async fn a_fresh_root_under_a_holder_expecting_other_data_is_refused() {
    let other = "b".repeat(64);
    for (held, requested) in [
        (None, Some(BORN)),
        (Some(BORN), None),
        (Some(BORN), Some(other.as_str())),
    ] {
        let test = test_dir();
        let socket = start_holding(&test, &["root"], Ok(vec![holder("data", held)]));

        let error = create(&socket, requested).await;
        assert!(
            error.contains(crate::volume_copy::HELD_FOR_OTHER_DATA),
            "{held:?} took {requested:?}: {error}"
        );
        assert!(!test.0.join("volume").exists(), "no root was made");
        assert!(
            !commands(&test).contains("zfs create"),
            "{}",
            commands(&test)
        );
    }
}

/// The control: a fresh root whose origin every holder expects is made, and a Docker that
/// cannot list holders makes none.
#[tokio::test]
async fn a_fresh_root_is_made_only_under_holders_expecting_it() {
    for (held, requested) in [(Some(BORN), Some(BORN)), (None, None)] {
        let test = test_dir();
        let label = held.map_or_else(|| legacy("data"), str::to_owned);
        let socket = start_holding(&test, &["root"], Ok(vec![holder("data", Some(&label))]));

        assert_eq!(create(&socket, requested).await, "", "{held:?}");
        assert!(test.0.join("volume").exists(), "the root was made");
        assert_eq!(property(&test, ROOT, "ployz:origin").as_deref(), requested);
    }

    let test = test_dir();
    let socket = start_holding(&test, &["root"], Err("connection refused".into()));
    let error = create(&socket, None).await;
    assert!(error.contains("Docker is not answering"), "{error}");
    assert!(!test.0.join("volume").exists(), "no root was made");
}
