use serde_json::{Value, json};

use super::*;

const RULE: &str = "0123456789abcdef";
const NONCE: &str = "00c0ffee";

fn machine(byte: char) -> MachineId {
    MachineId::parse(byte.to_string().repeat(32)).unwrap()
}

fn namespace_on(machine: &MachineId) -> Namespace {
    Namespace::parse(format!("pv-{RULE}-{}-{NONCE}", PreviewHome::of(machine))).unwrap()
}

fn physical(namespace: &Namespace) -> DockerVolumeName {
    namespace.volume_name(&DockerVolumeName::parse("db").unwrap())
}

/// A spec mounting tmpfs at `/tmp` and a Config at `/etc/site.conf`, reaching nothing else.
fn contained() -> Value {
    json!({
        "name": "web",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "nginx", "pull_policy": "missing",
            "config_mounts": [{"config_name": "site", "target": "/etc/site.conf"}]},
        "configs": [{"name": "site", "content": [104, 105]}],
        "volumes": [{"reference": "scratch", "source": {"kind": "tmpfs"}}],
        "mounts": [{"volume": "scratch", "target": "/tmp"}],
    })
}

fn spec(value: Value) -> RequestedServiceSpec {
    serde_json::from_value(value).unwrap()
}

#[test]
fn only_the_exact_form_is_a_preview_namespace() {
    let home = machine('a');
    assert!(PreviewNamespace::of(&namespace_on(&home)).is_some());
    let home = PreviewHome::of(&home);
    for ordinary in [
        "pv-production".to_owned(),
        format!("pv-{RULE}-{home}"),
        format!("pv-{RULE}-{home}-{NONCE}-extra"),
        format!("pv-{}-{home}-{NONCE}", &RULE[..15]),
        format!("pv-{RULE}-{home}-{NONCE}0"),
        format!("pv-{RULE}-{home}-0bad-hex"),
        format!("pr-{RULE}-{home}-{NONCE}"),
    ] {
        let namespace = Namespace::parse(ordinary.as_str()).unwrap();
        assert_eq!(PreviewNamespace::of(&namespace), None, "{ordinary}");
    }
}

#[test]
fn a_preview_mounts_a_tmpfs_at_each_image_volume_no_mount_covers() {
    let namespace = namespace_on(&machine('a'));
    let spec = spec(contained());
    let image =
        |declared: &[&str]| uncovered_image_volumes(&namespace, &spec, declared.iter().copied());
    let path = |path: &str| ContainerPath::parse(path).unwrap();
    assert_eq!(image(&[]), Ok(vec![]));
    assert_eq!(image(&["/tmp", "/tmp/", "/etc/site.conf"]), Ok(vec![]));
    assert_eq!(
        image(&["/tmp", "/var/lib/postgresql", "/var/lib/postgresql/"]),
        Ok(vec![path("/var/lib/postgresql")])
    );
    assert_eq!(image(&["/tmp/./", "//tmp/x/.."]), Ok(vec![]));
    for unmountable in ["/", "data", "/da\0ta"] {
        assert_eq!(
            image(&[unmountable]),
            Err(PreviewRefusal::ImageVolume {
                target: unmountable.to_owned()
            })
        );
    }
    assert_eq!(
        image(&["/data/db", "/data/configdb"]),
        Ok(vec![path("/data/db"), path("/data/configdb")])
    );
    let ordinary = Namespace::parse("shop-production").unwrap();
    assert_eq!(
        uncovered_image_volumes(&ordinary, &spec, ["/var/lib/postgresql"]),
        Ok(vec![])
    );
}

/// A Close destroys a copy only when it carries the origin the preview's own Volume of that
/// name was born with: the one a mount of it expects. A Volume of the Namespace under
/// another name, or another preview's, never matches.
#[test]
fn a_preview_names_the_origin_only_its_own_volume_carries() {
    let namespace = namespace_on(&machine('a'));
    let preview = PreviewNamespace::of(&namespace).unwrap();
    let db = physical(&namespace);
    let born = preview.birth("db");
    let own = preview.own_origin(db.as_str()).unwrap();
    assert_eq!(own, VolumeOrigin::expected(Some(&born), &db).unwrap());
    assert!(own.is_preview());
    let other = namespace.volume_name(&DockerVolumeName::parse("cache").unwrap());
    assert_ne!(preview.own_origin(other.as_str()), Some(own));
    let sibling = PreviewNamespace::of(&namespace_on(&machine('b'))).unwrap();
    assert_eq!(sibling.own_origin(db.as_str()), None);
    assert_eq!(preview.own_origin(namespace.as_str()), None);
    assert_eq!(preview.own_origin(&format!("{namespace}_")), None);
}
