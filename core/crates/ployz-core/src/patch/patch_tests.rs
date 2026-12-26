use std::num::NonZeroU32;

use super::*;
use crate::{
    Ciphertext, ContainerResources, Namespace, Placement, PullPolicy, RequestedServiceSpec,
    RestartPolicy, SealedScope, SealedValue, ServiceContainerSpec, ServiceId, ServiceMode,
    ServiceName, UpdateConfig,
};

pub(super) fn namespace() -> Namespace {
    Namespace::parse("shop--production").unwrap()
}

pub(super) fn id(hex: char) -> ServiceId {
    ServiceId::parse(hex.to_string().repeat(32)).unwrap()
}

pub(super) fn name(name: &str) -> ServiceName {
    ServiceName::parse(name).unwrap()
}

pub(super) fn spec(service: &str, image: &str) -> RequestedServiceSpec {
    RequestedServiceSpec {
        name: name(service),
        mode: ServiceMode::Replicated {
            replicas: NonZeroU32::new(2).unwrap(),
        },
        container: ServiceContainerSpec {
            shared_writes: Default::default(),
            image: image.into(),
            command: Vec::new(),
            entrypoint: Vec::new(),
            environment: Default::default(),
            sealed_identity: None,
            labels: Default::default(),
            hostname: None,
            extra_hosts: Vec::new(),
            cap_add: Vec::new(),
            cap_drop: Vec::new(),
            healthcheck: None,
            pull_policy: PullPolicy::Missing,
            init: None,
            user: None,
            working_directory: None,
            tty: false,
            open_stdin: false,
            privileged: false,
            pid_mode: None,
            resources: ContainerResources::default(),
            stop_timeout_secs: None,
            stop_signal: None,
            sysctls: Default::default(),
            network: None,
            restart: RestartPolicy::default(),
        },
        placement: Placement::default(),
        regions: Default::default(),
        rows: Default::default(),
        preferences: None,
        ports: Vec::new(),
        mount_graph: Default::default(),
        pre_deploy: None,
        update: UpdateConfig::default(),
    }
}

pub(super) fn sealed(byte: u8) -> EnvValue {
    EnvValue::Sealed(SealedValue {
        sealed: Ciphertext::from_bytes(vec![byte; 48]),
        scope: SealedScope::Shared,
        key: "TOKEN".into(),
    })
}

pub(super) fn image(from: &str, to: &str) -> Edit {
    Edit::Image(Change {
        from: from.into(),
        to: to.into(),
    })
}

pub(super) fn var(key: &str, from: Option<EnvValue>, to: Option<EnvValue>) -> Edit {
    Edit::Var {
        key: key.into(),
        from,
        to,
    }
}

pub(super) const OLD: &str =
    "nginx:1.28-alpine@sha256:1111111111111111111111111111111111111111111111111111111111111111";

pub(super) fn text(value: &str) -> Option<EnvValue> {
    Some(EnvValue::Text(value.into()))
}

fn staged() -> Patch {
    let mut patch = Patch::empty(namespace());
    patch.stage(id('a'), name("web"), var("LOG_LEVEL", None, text("debug")));
    patch.stage(id('a'), name("web"), image(OLD, "nginx:1.29-alpine"));
    patch.stage(id('a'), name("web"), var("TOKEN", None, Some(sealed(7))));
    patch.remove(id('b'), name("cron"));
    patch.put_new(spec("worker", "busybox:1.37"));
    patch
}

/// The bytes a file, Cloud's inbox and a link keep, which another release reads.
const GOLDEN: &str = r#"{"namespace":"shop--production","services":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{"edit":{"name":"web","edits":[{"image":{"from":"nginx:1.28-alpine@sha256:1111111111111111111111111111111111111111111111111111111111111111","to":"nginx:1.29-alpine"}},{"var":{"key":"LOG_LEVEL","from":null,"to":"debug"}},{"var":{"key":"TOKEN","from":null,"to":{"sealed":"BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH","scope":"shared","key":"TOKEN"}}}]}},"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb":{"remove":{"name":"cron"}}},"new":[{"name":"worker","mode":{"mode":"replicated","replicas":2},"container":{"image":"busybox:1.37","command":[],"entrypoint":[],"environment":{},"labels":{},"hostname":null,"extra_hosts":[],"cap_add":[],"cap_drop":[],"healthcheck":null,"pull_policy":"missing","init":null,"user":null,"working_directory":null,"tty":false,"open_stdin":false,"privileged":false,"pid_mode":null,"resources":{"cpu_nanos":null,"memory_bytes":null,"memory_reservation_bytes":null,"shared_memory_bytes":null,"devices":[],"device_reservations":[],"ulimits":{}},"stop_timeout_secs":null,"sysctls":{},"restart":{"name":"unless-stopped"},"config_mounts":[]},"placement":{"constraints":[]},"ports":[],"volumes":[],"mounts":[],"configs":[],"pre_deploy":null,"update":{"order":null,"monitor_millis":null}}]}"#;

#[test]
fn a_patch_keeps_its_bytes() {
    let patch = staged();
    assert_eq!(patch.to_json(), GOLDEN);
    assert_eq!(Patch::from_json(GOLDEN).unwrap(), patch);
    assert_eq!(Patch::from_fragment(&patch.to_fragment()).unwrap(), patch);
}

#[test]
fn a_newer_release_s_change_is_refused_not_dropped() {
    for newer in [
        GOLDEN.replacen(r#"{"name":"web","#, r#"{"note":"x","name":"web","#, 1),
        GOLDEN.replacen(r#"{"namespace":"#, r#"{"renames":{},"namespace":"#, 1),
        GOLDEN.replacen(r#"{"image":{"#, r#"{"gpu":{"#, 1),
    ] {
        assert!(
            matches!(Patch::from_json(&newer), Err(PatchError::Json(_))),
            "{newer}"
        );
    }
}

#[test]
fn a_patch_never_holds_two_edits_of_one_field() {
    let twice = GOLDEN.replacen(
        r#""key":"TOKEN","from":null"#,
        r#""key":"LOG_LEVEL","from":null"#,
        1,
    );
    assert!(matches!(
        Patch::from_json(&twice),
        Err(PatchError::FieldTwice {
            field: Field::Var { .. },
            ..
        })
    ));
}

#[test]
fn staging_keeps_the_first_base_and_staging_back_unstages() {
    let mut patch = Patch::empty(namespace());
    patch.stage(
        id('a'),
        name("web"),
        var("LOG_LEVEL", text("info"), text("debug")),
    );
    patch.stage(
        id('a'),
        name("web"),
        var("LOG_LEVEL", text("debug"), text("trace")),
    );
    let ServiceChange::Edit { edits, .. } = &patch.services()[&id('a')] else {
        panic!("an edit");
    };
    assert_eq!(edits, &[var("LOG_LEVEL", text("info"), text("trace"))]);
    patch.stage(
        id('a'),
        name("web"),
        var("LOG_LEVEL", text("trace"), text("info")),
    );
    assert!(patch.is_empty());
}

#[test]
fn a_removal_outranks_later_edits_until_unstaged() {
    let mut patch = Patch::empty(namespace());
    patch.remove(id('a'), name("web"));
    patch.stage(id('a'), name("web"), image(OLD, "nginx:1.29-alpine"));
    assert!(matches!(
        patch.services()[&id('a')],
        ServiceChange::Remove { .. }
    ));
    patch.unstage(&id('a'));
    assert!(patch.is_empty());
}

#[test]
fn a_damaged_link_is_refused() {
    assert!(matches!(
        Patch::from_fragment("not*base64"),
        Err(PatchError::Fragment)
    ));
    let fragment = format!("#{}", staged().to_fragment());
    assert_eq!(Patch::from_fragment(&fragment).unwrap(), staged());
}

/// One edit of every kind, as another release reads them.
const EVERY_EDIT: &str = r#"{"namespace":"shop--production","services":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{"edit":{"name":"web","edits":[{"image":{"from":"nginx:1.28-alpine","to":"nginx:1.29-alpine"}},{"command":{"from":[],"to":["nginx","-g","daemon off;"]}},{"entrypoint":{"from":[],"to":["/docker-entrypoint.sh"]}},{"var":{"key":"LOG_LEVEL","from":null,"to":"debug"}},{"sealed_identity":{"from":null,"to":{"organization":"acme","environment":"314faa12-065b-5eb4-bfe7-e8cb8a6d3bea","service":"a1e8fadc-5561-400e-aecb-da06c1f9110b"}}},{"healthcheck":{"from":null,"to":{"state":"disabled"}}},{"resources":{"from":{"cpu_nanos":null,"memory_bytes":null,"memory_reservation_bytes":null,"shared_memory_bytes":null,"devices":[],"device_reservations":[],"ulimits":{}},"to":{"cpu_nanos":null,"memory_bytes":536870912,"memory_reservation_bytes":null,"shared_memory_bytes":null,"devices":[],"device_reservations":[],"ulimits":{}}}},{"restart":{"from":{"name":"unless-stopped"},"to":{"name":"on-failure","maximum_retry_count":3}}},{"stop_timeout":{"from":null,"to":30}},{"stop_signal":{"from":null,"to":"SIGQUIT"}},{"replicas":{"from":{"mode":{"mode":"replicated","replicas":2}},"to":{"mode":{"mode":"replicated","replicas":3}}}},{"placement":{"from":{"constraints":[]},"to":{"constraints":["node.labels.zone==a"]}}},{"ports":{"from":[],"to":[{"mode":"ingress","hostname":"shop.example.com","load_balancer_port":443,"container_port":80,"http_protocol":"http"}]}},{"pre_deploy":{"from":null,"to":{"command":["migrate"],"environment":{},"privileged":null,"timeout_millis":60000,"user":null}}},{"update":{"from":{"order":null,"monitor_millis":null},"to":{"order":"stop_first","monitor_millis":5000}}},{"config":{"name":"app.toml","from":null,"to":[112,111,114,116]}},{"config_mounts":{"from":[],"to":[{"config_name":"app.toml","target":"/etc/app.toml","uid":null,"gid":null,"mode":null}]}},{"volume":{"target":"/data","from":{"name":"data","maximum_bytes":1073741824,"birth":{"namespace":"shop--production","name":"data","made_at":1000,"nonce":"00000000000000000000000000000000"}},"to":{"name":"data-2","maximum_bytes":1073741824,"birth":{"namespace":"shop--production","name":"data-2","made_at":1000,"nonce":"00000000000000000000000000000000"}}}}]}}}}"#;

#[test]
fn every_edit_keeps_its_bytes() {
    let patch = Patch::from_json(EVERY_EDIT).unwrap();
    assert_eq!(patch.to_json(), EVERY_EDIT);
    let ServiceChange::Edit { edits, .. } = &patch.services()[&id('a')] else {
        panic!("an edit");
    };
    let fields: std::collections::BTreeSet<Field> = edits.iter().map(Edit::field).collect();
    assert_eq!(fields.len(), 18, "{fields:?}");
}

/// A field a newer release put anywhere in a Patch, down in the spec types that Servers
/// read leniently, refuses the Patch instead of deploying without it.
#[test]
fn a_newer_release_s_field_anywhere_refuses_the_patch() {
    let edits: serde_json::Value = serde_json::from_str(EVERY_EDIT).unwrap();
    let golden: serde_json::Value = serde_json::from_str(GOLDEN).unwrap();
    let kinds = edits
        .pointer("/services/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/edit/edits")
        .and_then(serde_json::Value::as_array)
        .unwrap()
        .iter()
        .map(|edit| edit.as_object().unwrap().keys().next().unwrap().clone())
        .collect::<Vec<_>>();
    let mut cases: Vec<(String, serde_json::Value)> = Vec::new();
    for (index, kind) in kinds.into_iter().enumerate() {
        let mut patch = edits.clone();
        let at = format!("/services/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/edit/edits/{index}/{kind}");
        // The new value itself when it is an object, its first item when a list, or else
        // the edit beside its `from` and `to`.
        let target = [format!("{at}/to/0"), format!("{at}/to"), at]
            .into_iter()
            .find(|path| {
                patch
                    .pointer(path)
                    .is_some_and(serde_json::Value::is_object)
            })
            .unwrap();
        patch
            .pointer_mut(&target)
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .insert("hardened".into(), true.into());
        cases.push((kind, patch));
    }
    for (case, at) in [
        ("new Service container", "/new/0/container"),
        ("new Service", "/new/0"),
    ] {
        // An unknown field is refused whatever it holds: `false`, `[]` or `{}` may well
        // be what turns a newer release's protection on.
        for value in [
            serde_json::json!(true),
            serde_json::json!(false),
            serde_json::json!([]),
            serde_json::json!({}),
        ] {
            let mut patch = golden.clone();
            patch
                .pointer_mut(at)
                .and_then(serde_json::Value::as_object_mut)
                .unwrap()
                .insert("hardened".into(), value.clone());
            cases.push((format!("{case} {value}"), patch));
        }
    }
    for (case, patch) in cases {
        assert!(
            Patch::from_json(&patch.to_string()).is_err(),
            "{case} kept a field this release doesn't know"
        );
    }
}

/// A set-typed list keeps one of each item, so a list naming one twice drops nothing.
#[test]
fn a_set_named_twice_is_not_a_dropped_field() {
    let twice = EVERY_EDIT.replacen(
        r#""constraints":["node.labels.zone==a"]"#,
        r#""constraints":["node.labels.zone==a","node.labels.zone==a"]"#,
        1,
    );
    assert_ne!(twice, EVERY_EDIT);
    assert_eq!(
        Patch::from_json(&twice).unwrap(),
        Patch::from_json(EVERY_EDIT).unwrap()
    );
}

/// A field this release knows and writes only when set, spelled out empty, as another
/// writer may, drops nothing.
#[test]
fn a_known_field_spelled_out_empty_is_read() {
    let mut spelled: serde_json::Value = serde_json::from_str(GOLDEN).unwrap();
    for (at, field, value) in [
        (
            "/new/0/update",
            "snapshot_before_start",
            serde_json::json!([]),
        ),
        ("/new/0/container", "shared_writes", serde_json::json!([])),
        ("/new/0", "regions", serde_json::json!({})),
        ("/new/0", "rows", serde_json::json!([])),
        ("", "services", serde_json::json!({})),
    ] {
        spelled
            .pointer_mut(at)
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .insert(field.into(), value);
    }
    let mut services = Patch::from_json(GOLDEN).unwrap().services().clone();
    services.clear();
    let read = Patch::from_json(&spelled.to_string()).unwrap();
    assert_eq!(
        read.new_services(),
        Patch::from_json(GOLDEN).unwrap().new_services()
    );
    assert_eq!(read.services(), &services);
}

fn config_spec(files: &[(&str, &str)], mounts: &[&str]) -> RequestedServiceSpec {
    let mut spec = spec("web", "nginx:1.29-alpine");
    let configs = (files.iter())
        .map(|(name, text)| crate::ConfigSpec {
            name: (*name).to_owned(),
            content: text.as_bytes().to_vec(),
        })
        .collect();
    let mounts = (mounts.iter())
        .map(|name| serde_json::from_value(serde_json::json!({ "config_name": name })).unwrap())
        .collect();
    spec.set_config_graph(crate::ServiceConfigGraph::parse(configs, mounts).unwrap())
        .unwrap();
    spec
}

fn config(name: &str, from: Option<&str>, to: Option<&str>) -> Edit {
    Edit::Config {
        name: name.to_owned(),
        from: from.map(|text| text.as_bytes().to_vec()),
        to: to.map(|text| text.as_bytes().to_vec()),
    }
}

fn mounts(from: &[&str], to: &[&str]) -> Edit {
    // As a spec holds them once its graph is set: each target spelled out.
    let list = |names: &[&str]| {
        (names.iter())
            .map(|name| {
                serde_json::from_value(
                    serde_json::json!({ "config_name": name, "target": format!("/{name}") }),
                )
                .unwrap()
            })
            .collect()
    };
    Edit::ConfigMounts(Change {
        from: list(from),
        to: list(to),
    })
}

/// A file and its mount go away together in either order: they must agree only once both
/// landed. A file left mounted, or an edit of content someone changed since, lands nothing.
#[test]
fn config_files_and_mounts_land_together_and_must_agree_after() {
    for edits in [
        vec![
            config("app.toml", Some("a"), None),
            mounts(&["app.toml"], &[]),
        ],
        vec![
            mounts(&["app.toml"], &[]),
            config("app.toml", Some("a"), None),
        ],
    ] {
        let mut landed = config_spec(&[("app.toml", "a")], &["app.toml"]);
        let result = super::land_edits(&edits, &mut landed);
        assert!(
            result.moved.is_empty() && result.invalid_configs.is_none(),
            "{result:?}"
        );
        assert!(landed.configs().is_empty() && landed.config_mounts().is_empty());
    }
    let mut kept_mounted = config_spec(&[("app.toml", "a")], &["app.toml"]);
    let result = super::land_edits(&[config("app.toml", Some("a"), None)], &mut kept_mounted);
    assert!(
        result.invalid_configs.is_some(),
        "a mount names a file that went away"
    );
    let mut changed = config_spec(&[("app.toml", "b")], &[]);
    let result = super::land_edits(&[config("app.toml", Some("a"), Some("c"))], &mut changed);
    assert_eq!(
        result.moved,
        std::collections::BTreeSet::from([Field::Config {
            name: "app.toml".into()
        }])
    );
    let mut added = config_spec(&[], &[]);
    let result = super::land_edits(
        &[
            config("app.toml", None, Some("port = 80")),
            mounts(&[], &["app.toml"]),
        ],
        &mut added,
    );
    assert!(
        result.moved.is_empty() && result.invalid_configs.is_none(),
        "{result:?}"
    );
    assert_eq!(
        added
            .configs()
            .first()
            .map(|config| config.content.as_slice()),
        Some(b"port = 80".as_slice())
    );
    assert_eq!(
        added
            .config_mounts()
            .first()
            .map(|mount| mount.config_name.as_str()),
        Some("app.toml")
    );
}

/// A rollback is the edits from what runs to the kept spec: they land to exactly that spec,
/// at the replica count that runs now, and a difference no edit carries refuses it rather than
/// signing a half rollback.
#[test]
fn a_rollback_lands_the_kept_spec_at_the_running_count_or_refuses() {
    let mut kept = config_spec(&[("app.toml", "port = 80")], &["app.toml"]);
    kept.container
        .environment
        .insert("LOG_LEVEL".into(), EnvValue::Text("info".into()));
    let mut now = config_spec(&[("app.toml", "port = 81")], &[]);
    now.container.image = "nginx:1.30-alpine".into();
    now.mode = ServiceMode::Replicated {
        replicas: 3.try_into().unwrap(),
    };
    now.container
        .environment
        .insert("DEBUG".into(), EnvValue::Text("1".into()));
    let running = now
        .to_resolved(id('a'), crate::ResolvedUpdateConfig::default())
        .unwrap();
    let edits = super::edits_to(&running, &kept).unwrap();
    let mut landed = running.to_requested();
    let result = super::land_edits(&edits, &mut landed);
    assert!(result.moved.is_empty() && result.invalid_configs.is_none());
    assert_eq!(landed.mode, now.mode);
    landed.mode = kept.mode.clone();
    assert_eq!(landed, kept);
    let mut spread = running.clone();
    spread.regions = [("fsn", 2), ("hel", 1)]
        .map(|(region, count)| {
            (
                crate::Region::parse(region).unwrap(),
                count.try_into().unwrap(),
            )
        })
        .into();
    let mut landed = spread.to_requested();
    super::land_edits(&super::edits_to(&spread, &kept).unwrap(), &mut landed);
    assert_eq!((landed.mode, landed.regions.len()), (now.mode, 0));
    let mut privileged = kept.clone();
    privileged.container.privileged = true;
    assert_eq!(
        super::edits_to(&running, &privileged),
        Err(super::Unreachable)
    );
}
