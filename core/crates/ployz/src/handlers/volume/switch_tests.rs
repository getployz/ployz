use super::*;

/// `spec`, as only a Server that is gone ran it.
pub(crate) fn lost(volumes: &[(&str, &str)], server_left: bool) -> Lost {
    let names: std::collections::BTreeSet<_> = volumes.iter().map(|(name, _)| *name).collect();
    let namespace = Namespace::parse("shop--production").unwrap();
    let mut spec = spec(volumes);
    spec.mount_graph = spec.mount_graph.scope_to_namespace(&namespace).unwrap();
    let id = ServiceId::parse("a".repeat(32)).unwrap();
    Lost {
        namespace,
        service: spec.name.clone(),
        service_id: id,
        server: ployz_core::MachineName::parse("machine-2").unwrap(),
        server_id: MachineId::parse("2".repeat(32)).unwrap(),
        server_left,
        spec: (spec.to_resolved(id, ployz_core::ResolvedUpdateConfig::default())).unwrap(),
        held: Some(ployz_client::lost::Held::Data {
            volumes: names.into_iter().map(str::to_owned).collect(),
        }),
    }
}

/// A Service that mounts each of `volumes`, by name and path, with a 5 GB limit.
fn spec(volumes: &[(&str, &str)]) -> RequestedServiceSpec {
    let mounts = |(name, path): &(&str, &str)| json!({ "volume": name, "target": path });
    let mut names: Vec<_> = volumes.iter().map(|(name, _)| *name).collect();
    names.dedup();
    let volume = |name: &&str| {
        json!({ "reference": name, "source": {
            "kind": "provisioned", "name": name, "maximum_bytes": 5_000_000_000_u64,
            "birth": birth(name, 1),
        }})
    };
    serde_json::from_value(json!({
        "name": "db",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "postgres:18", "pull_policy": "missing" },
        "volumes": names.iter().map(volume).collect::<Vec<_>>(),
        "mounts": volumes.iter().map(mounts).collect::<Vec<_>>(),
    }))
    .unwrap()
}

pub(crate) fn birth(name: &str, nonce: u8) -> VolumeBirth {
    serde_json::from_value(json!({
        "namespace": "shop--production", "name": name, "made_at": 1000,
        "nonce": format!("{nonce:032x}"),
    }))
    .unwrap()
}

fn db(volumes: &[(&str, &str)], path: Option<&str>) -> Result<Switching, Error> {
    let id = ServiceId::parse("a".repeat(32)).unwrap();
    let path = path.map(|path| ContainerPath::parse(path).unwrap());
    let name = ServiceName::parse("db").unwrap();
    Switching::at((id, &name), &spec(volumes), path.as_ref())
}

#[test]
fn a_service_with_several_volumes_switches_only_the_one_named() {
    let two = [("data", "/data"), ("wal", "/wal")];
    let unnamed = db(&two, None).unwrap_err();
    assert_eq!(
        unnamed.report().code,
        RpcErrorCode::from(crate::ui::CHOICE_REQUIRED)
    );
    let wal = db(&two, Some("/wal")).unwrap();
    assert_eq!(wal.on.volume.name.as_str(), "wal");
    assert_eq!(wal.flag(), "db:/wal", "the way back names the path too");
    assert!(db(&two, Some("/elsewhere")).is_err());
}

#[test]
fn every_path_on_the_volume_moves_with_it_and_keeps_the_real_size_limit() {
    let twice = db(&[("data", "/data"), ("data", "/backup")], None).unwrap();
    let docker = DockerVolumeName::parse("shop--production_data-2").unwrap();
    let copy = |machine: char, role: &str, bytes: u64| {
        json!({ "machine_id": machine.to_string().repeat(32), "value": {
            "volumes": [{
                "id": { "machine_id": machine.to_string().repeat(32), "name": docker },
                "storage": { "kind": "provisioned", "mountpoint": "/v",
                    "bound_bytes": bytes, "used_bytes": 1, "role": role },
            }],
            "incarnations": [{
                "name": docker, "incarnation": "zfs:1:1", "birth": birth("data-2", 2),
            }],
        }})
    };
    let listed: PartialResult<VolumeInventory, RpcError> = serde_json::from_value(json!({
        "successes": [copy('1', "slot", 5_000_000_000), copy('2', "writer", 20_000_000_000)],
        "failures": [], "omissions": [],
    }))
    .unwrap();
    let held = held(&listed, &docker).unwrap();
    let namespace = Namespace::parse("shop--production").unwrap();
    let name = DockerVolumeName::parse("data-2").unwrap();
    let onto = (&name, held.size, held.birth.as_ref().unwrap());
    let patch = patch(&namespace, std::slice::from_ref(&twice), onto);
    let mut landed = spec(&[("data", "/data"), ("data", "/backup")]);
    let Some(ployz_core::patch::ServiceChange::Edit { edits, .. }) =
        patch.services().get(&twice.id)
    else {
        panic!("{patch:?}");
    };
    for edit in edits {
        edit.land(&mut landed).unwrap();
    }
    let [only] = &mounted(&landed)[..] else {
        panic!("one Volume is mounted twice");
    };
    assert_eq!(only.volume.name, name);
    assert_eq!(only.volume.maximum_bytes.get(), 20_000_000_000);
    assert_eq!(only.at.len(), 2);
}

#[test]
fn a_switch_that_stopped_says_where_the_service_and_its_writes_are() {
    let db = db(&[("data", "/data")], None).unwrap();
    for (left, stopped, expected) in [
        (
            Some(Stand::Back),
            true,
            "Stopped. db went back to data. Anything written to data-2 stays there.",
        ),
        (
            Some(Stand::Back),
            false,
            "The switch to data-2 didn't finish, and db went back to data. Anything written to data-2 stays there.",
        ),
        (
            Some(Stand::Unreached),
            true,
            "Stopped. db started on data-2, but can't be reached yet.",
        ),
        (
            Some(Stand::Switched),
            false,
            "db switched to data-2, but not every step finished.",
        ),
        (
            Some(Stand::Down),
            false,
            "The switch to data-2 didn't finish, and no copy of db runs now.",
        ),
        (
            Some(Stand::Unsettled),
            false,
            "The switch to data-2 didn't finish.",
        ),
        (None, true, "Stopped. The switch to data-2 didn't finish."),
    ] {
        let said = stopped_short(left, std::slice::from_ref(&db), "data-2", stopped);
        assert_eq!(said, expected);
    }
}
