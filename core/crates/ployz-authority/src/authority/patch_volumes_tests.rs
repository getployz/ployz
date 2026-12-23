use serde_json::{Value, json};

use super::*;
use crate::{
    VolumeBirth, VolumeOrigin,
    authority::birth::tests::{at, listed, mounting},
};

const NOW: u64 = 1_793_714_520_000;

fn source(kind: &str, birth: Option<&VolumeBirth>) -> Value {
    let mut source = match kind {
        "ordinary" => {
            json!({"kind": kind, "name": "data", "driver": {"name": "local", "options": {}}})
        }
        _ => json!({"kind": kind, "name": "data", "maximum_bytes": 1024}),
    };
    if let Some(birth) = birth {
        source["birth"] = serde_json::to_value(birth).unwrap();
    }
    source
}

fn service(name: &str, source: Value) -> RequestedServiceSpec {
    let mut spec = mounting(source, json!({"volume": "data", "target": "/data"}));
    spec.name = crate::ServiceName::parse(name).unwrap();
    spec
}

fn birth(nonce: u8) -> VolumeBirth {
    serde_json::from_value(json!({
        "namespace": "app", "name": "data", "made_at": NOW, "nonce": format!("{nonce:02x}").repeat(16),
    }))
    .unwrap()
}

/// `spec`'s Container as its Server lists it, with its Volumes named for Namespace `app`.
fn seen(mut spec: RequestedServiceSpec, running: bool) -> ContainerObservation {
    let app = Namespace::parse("app").unwrap();
    spec.mount_graph = spec.mount_graph.scope_to_namespace(&app).unwrap();
    listed(&spec, running, false)
}

fn review(spec: RequestedServiceSpec, containers: Vec<ContainerObservation>) -> PatchVolumes {
    let asked = PatchVolumesAsked {
        namespace: Namespace::parse("app").unwrap(),
        specs: vec![spec],
        containers,
        first_on: BTreeMap::from([(
            DockerVolumeName::parse("data").unwrap(),
            MachineId::parse("1".repeat(32)).unwrap(),
        )]),
        made_at: at(NOW),
        seed: [5; 16],
    };
    asked.review().unwrap().remove(0)
}

/// The source mounted, who else runs, the data it says it holds, and whether it reaches the host.
type Case = (
    &'static str,
    Value,
    Vec<ContainerObservation>,
    Option<&'static str>,
    bool,
);

/// A hacked Cloud picks every field of a request. Only a Volume with no birth and no holder is
/// new, and each other one reads as data, by the Service that has it.
#[test]
fn only_a_volume_this_approval_made_reads_as_new() {
    let db = |running| {
        vec![seen(
            service("db", source("provisioned", Some(&birth(9)))),
            running,
        )]
    };
    let mut both = db(true);
    both.push(seen(
        service("stats", source("provisioned", Some(&birth(9)))),
        true,
    ));
    let mut moved = birth(1);
    let origin = VolumeOrigin::expected(
        Some(&birth(9)),
        &DockerVolumeName::parse("app_data").unwrap(),
    );
    moved.nonce = VolumeBirth::moved_nonce(&origin.unwrap());
    let hidden = json!({"kind": "ordinary", "name": "data",
        "driver": {"name": "local", "options": {"type": "none", "o": "bind", "device": "/etc"}}});
    let external = |name: &str| json!({"kind": "external", "name": name});
    let cases: [Case; 12] = [
        (
            "no birth",
            source("provisioned", None),
            Vec::new(),
            None,
            false,
        ),
        (
            "no birth, Docker's",
            source("ordinary", None),
            Vec::new(),
            None,
            false,
        ),
        ("host files", hidden, Vec::new(), None, true),
        (
            "db's birth",
            source("provisioned", Some(&birth(9))),
            db(true),
            Some("that db uses now"),
            false,
        ),
        (
            "db's birth, which stats already shares",
            source("provisioned", Some(&birth(9))),
            both,
            Some("that db and stats use now"),
            false,
        ),
        (
            "db's, stopped",
            source("provisioned", Some(&birth(9))),
            db(false),
            Some("that a container of db mounts"),
            false,
        ),
        (
            "a birth nobody holds",
            source("provisioned", Some(&birth(2))),
            db(true),
            Some("no server lists a container using"),
            false,
        ),
        (
            "a move of db's",
            source("provisioned", Some(&moved)),
            db(true),
            Some("a move of the data db mounts"),
            false,
        ),
        (
            "from before births",
            source("provisioned", None),
            vec![seen(service("db", source("provisioned", None)), true)],
            Some("that db uses now"),
            false,
        ),
        (
            "external",
            external("app_data"),
            db(true),
            Some("that db uses now, in app"),
            true,
        ),
        (
            "external, unused",
            external("elsewhere"),
            db(true),
            Some("data from outside this Service"),
            true,
        ),
        (
            "bind",
            json!({"kind": "bind", "machine_path": "/etc"}),
            Vec::new(),
            None,
            true,
        ),
    ];
    for (name, source, containers, data, reaches_host) in cases {
        let bind = name == "bind";
        let reviewed = review(service("stats", source), containers);
        let volume = &reviewed.volumes["data"];
        assert_eq!(volume.fresh, data.is_none() && !bind, "{name}: {volume:?}");
        assert_eq!(volume.reaches_host, reaches_host, "{name}: {volume:?}");
        match (data, &volume.data) {
            (None, None) => {}
            (Some(says), Some(said)) if said.contains(says) => {}
            _ => panic!("{name}: {volume:?}"),
        }
        assert!(reviewed.placement_signed, "{name}");
    }
}

/// A preview's births derive from its Namespace, so one minted here may name data that exists.
#[test]
fn a_previews_volume_is_never_called_new() {
    let namespace = Namespace::parse("pv-0123456789abcdef-01234567-89abcdef").unwrap();
    assert!(PreviewNamespace::of(&namespace).is_some());
    let asked = PatchVolumesAsked {
        namespace,
        specs: vec![service("web", source("provisioned", None))],
        containers: Vec::new(),
        first_on: BTreeMap::new(),
        made_at: at(NOW),
        seed: [5; 16],
    };
    let reviewed = asked.review().unwrap().remove(0);
    let volume = &reviewed.volumes["data"];
    assert!(!volume.fresh && volume.data.is_some(), "{volume:?}");
}
