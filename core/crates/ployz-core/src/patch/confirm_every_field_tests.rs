//! The review against the whole spec: every field changed alone gives a line or can't be
//! staged, and every field the spec types declare is one of them.

use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use ts_rs::{Config, TS, TypeVisitor};

use super::signed_lines;
use crate::patch::{Base, Edit, Patch, edits_between};
use crate::{EnvValue, Namespace, RequestedServiceSpec, ServiceId, ServiceName};

const WEB: &str = "0123456789abcdef0123456789abcdef";
const SEALED: [&str; 2] = [
    "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
    "a7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
];

/// A spec with every field set, or with `side` 1 the same spec with every value another one.
fn full(side: usize) -> Value {
    let or = |one: Value, two: Value| if side == 0 { one } else { two };
    let uuid = |n: usize| format!("00000000-0000-4000-8000-00000000000{}", n + side);
    let secret = json!({
        "sealed": SEALED.get(side),
        "scope": or(json!("shared"), json!({ "service": uuid(1) })),
        "key": or(json!("TOKEN"), json!("OTHER")),
    });
    let template = json!({ "template": [or(json!("https://a/"), json!("https://b/")), secret] });
    let server = |n: usize| format!("{}", n + side).repeat(32);
    let birth = json!({
        "namespace": or(json!("shop--production"), json!("shop--staging")),
        "name": or(json!("data"), json!("other")),
        "made_at": 1000 + side,
        "nonce": format!("{side}").repeat(32),
    });
    let with = |mut value: Value, fields: Value| {
        let (Some(into), Value::Object(fields)) = (value.as_object_mut(), fields) else {
            panic!("two objects")
        };
        into.extend(fields);
        value
    };
    let ingress = |mode: &str| {
        json!({
            "mode": mode,
            "hostname": or(json!("a.example.com"), json!("b.example.com")),
            "load_balancer_port": 443 + side,
            "container_port": 80 + side,
            "http_protocol": or(json!("http"), json!("https")),
        })
    };
    let host = |bind: Value| {
        json!({
            "mode": "host",
            "bind": bind,
            "published_port": 9000 + side,
            "container_port": 9000 + side,
            "transport_protocol": or(json!("tcp"), json!("udp")),
        })
    };
    let matched = json!({
        "servers": [or(json!("box-1"), json!("box-2"))],
        "services": [or(json!("db"), json!("cache"))],
        "labels": { "disk": or(json!("fast"), json!("slow")) },
    });
    json!({
        "name": or(json!("web"), json!("api")),
        "mode": { "mode": "replicated", "replicas": 2 + side },
        "container": {
            "image": format!("nginx:1.2{side}"),
            "command": ["serve", format!("--port={side}")],
            "entrypoint": [format!("/entry-{side}")],
            "environment": { "PLAIN": format!("{side}"), "SECRET": secret, "URL": template },
            "sealed_identity": {
                "organization": format!("org-{side}"),
                "environment": uuid(1),
                "service": uuid(2),
            },
            "labels": { "team": format!("{side}") },
            "hostname": format!("web-{side}"),
            "extra_hosts": [format!("db:10.0.0.{}", 1 + side)],
            "cap_add": [or(json!("NET_ADMIN"), json!("SYS_TIME"))],
            "cap_drop": [or(json!("CHOWN"), json!("KILL"))],
            "healthcheck": {
                "state": "http", "path": format!("/up{side}"), "port": 80 + side,
                "timeout_seconds": 5 + side,
            },
            "pull_policy": or(json!("missing"), json!("always")),
            "init": side == 0,
            "user": format!("100{side}"),
            "working_directory": format!("/app{side}"),
            "tty": side == 0,
            "open_stdin": side == 0,
            "privileged": side == 0,
            "pid_mode": or(json!("host"), json!("container:db")),
            "resources": {
                "cpu_nanos": 1_000_000_000 + side,
                "memory_bytes": 64_000_000 + side,
                "memory_reservation_bytes": 32_000_000 + side,
                "shared_memory_bytes": 1_000_000 + side,
                "devices": [{
                    "machine_path": format!("/dev/fuse{side}"),
                    "container_path": format!("/dev/fuse{side}"),
                    "cgroup_permissions": or(json!("rwm"), json!("r")),
                }],
                "device_reservations": [{
                    "driver": or(json!("nvidia"), json!("amd")),
                    "count": 1 + side,
                    "device_ids": [format!("{side}")],
                    "capabilities": [["gpu", format!("{side}")]],
                    "options": { "a": format!("{side}") },
                }],
                "ulimits": { "nofile": { "soft": 10 + side, "hard": 20 + side } },
            },
            "stop_timeout_secs": 30 + side,
            "stop_signal": or(json!("SIGTERM"), json!("SIGINT")),
            "sysctls": { "net.core.somaxconn": format!("{side}") },
            "restart": { "name": "on-failure", "maximum_retry_count": 3 + side },
            "network": or(json!("ingress_holder"), json!("tunnel")),
            "shared_writes": [or(json!("host"), json!("named"))],
            "config_mounts": [{
                "config_name": or(json!("one"), json!("two")),
                "target": format!("/etc/app{side}"),
                "uid": 1 + side, "gid": 1 + side, "mode": 420 + side,
            }],
        },
        "placement": { "constraints": [format!("node.labels.disk=={side}")] },
        "regions": or(json!({ "fsn": 2 }), json!({ "nbg": 3 })),
        "rows": [{
            "region": or(json!("fsn"), json!("nbg")),
            "pool": or(json!("fast"), json!("slow")),
            "labels": { "disk": format!("{side}") },
            "without": [or(json!("gpu"), json!("arm"))],
            "count": 2 + side,
        }],
        "preferences": { "prefer": matched, "avoid": matched },
        "ports": [
            ingress("ingress"),
            with(ingress("ingress_login"), json!({ "login": {
                "open": [format!("/open{side}")],
                "user_header": or(json!("X-User"), json!("X-Who")),
            } })),
            with(ingress("ingress_login"), json!({ "login": { "only": [format!("/only{side}")] } })),
            host(json!({ "kind": "address", "address": format!("10.0.0.{}", 1 + side) })),
            host(json!({ "kind": "prefix", "prefix": format!("10.{side}.0.0/16") })),
        ],
        "volumes": [
            { "reference": "host", "source": {
                "kind": "bind",
                "machine_path": format!("/srv/{side}"),
                "create_machine_path": side == 0,
                "propagation": or(json!("shared"), json!("slave")),
                "recursive": or(json!("disabled"), json!("readonly")),
            } },
            { "reference": "named", "source": {
                "kind": "ordinary",
                "name": format!("data{side}"),
                "driver": { "name": format!("driver{side}"), "options": { "a": format!("{side}") } },
                "labels": { "a": format!("{side}") },
                "birth": with(birth.clone(), json!({ "adopts": server(2) })),
            } },
            { "reference": "sized", "source": {
                "kind": "provisioned",
                "name": format!("sized{side}"),
                "maximum_bytes": 1_073_741_824_u64 * (1 + side as u64),
                "labels": { "a": format!("{side}") },
                "birth": with(birth, json!({ "first_on": server(4), "restored": true })),
            } },
            { "reference": "scratch", "source": {
                "kind": "tmpfs", "size_bytes": 1024 + side, "mode": 448 + side,
                "options": [["noexec", format!("{side}")]],
            } },
            { "reference": format!("loose{side}"), "source": {
                "kind": "external", "name": format!("outside{side}"),
            } },
        ],
        "mounts": [{
            "volume": or(json!("host"), json!("named")),
            "target": format!("/data{side}"),
            "read_only": side == 0,
            "no_copy": side == 0,
            "subpath": format!("sub{side}"),
        }],
        "configs": [
            { "name": "one", "content": [97 + side] },
            { "name": "two", "content": [99 + side] },
            { "name": format!("loose{side}"), "content": [101] },
        ],
        "pre_deploy": {
            "command": ["migrate", format!("{side}")],
            "environment": { "PLAIN": format!("{side}"), "SECRET": secret, "URL": template },
            "privileged": side == 0,
            "timeout_millis": 1000 + side,
            "user": format!("app{side}"),
        },
        "update": {
            "order": or(json!("start_first"), json!("stop_first")),
            "monitor_millis": 5 + side,
            "snapshot_before_start": [or(json!("db"), json!("cache"))],
        },
    })
}

/// [`full`] with the forms it can't hold at once: a Configured healthcheck.
fn configured(side: usize) -> Value {
    let mut spec = full(side);
    *spec.pointer_mut("/container/healthcheck").unwrap() = json!({
        "state": "configured",
        "test": ["CMD", format!("check{side}")],
        "interval_millis": 10 + side,
        "timeout_millis": 20 + side,
        "start_period_millis": 30 + side,
        "start_interval_millis": 40 + side,
        "retries": 5 + side,
        "deadline_millis": 60 + side,
    });
    spec
}

fn parsed(spec: &Value) -> Option<RequestedServiceSpec> {
    serde_json::from_value(spec.clone()).ok()
}

/// Every single change to `was` at or under `at`: each value replaced by the one `other`
/// holds there or an empty one, or left out (`None`), and each list with an empty item more.
fn changes(at: &str, was: &Value, other: &Value, into: &mut Vec<(String, Option<Value>)>) {
    for value in [Some(other.clone()), None, Some(json!([])), Some(json!({}))] {
        into.push((at.to_owned(), value));
    }
    match was {
        Value::Array(items) => {
            for empty in [json!([]), json!({}), json!("")] {
                let mut longer = items.clone();
                longer.push(empty);
                into.push((at.to_owned(), Some(Value::Array(longer))));
            }
            for (index, item) in items.iter().enumerate() {
                let other = other.get(index).unwrap_or(&Value::Null);
                changes(&format!("{at}/{index}"), item, other, into);
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                let other = other.get(key).unwrap_or(&Value::Null);
                changes(&format!("{at}/{key}"), value, other, into);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// What a person reads before `edits` of a Service are signed.
fn lines_of(edits: Vec<Edit>) -> Vec<String> {
    let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
    for edit in edits {
        patch.stage(
            ServiceId::parse(WEB).unwrap(),
            ServiceName::parse("web").unwrap(),
            edit,
        );
    }
    said(&patch, &Base::default())
}

fn lines_of_new(spec: RequestedServiceSpec) -> Vec<String> {
    let mut patch = Patch::empty(Namespace::parse("shop--production").unwrap());
    patch.put_new(spec);
    said(&patch, &Base::default())
}

fn said(patch: &Patch, base: &Base) -> Vec<String> {
    (signed_lines(patch, base, &BTreeSet::new()).iter())
        .map(ToString::to_string)
        .collect()
}

/// Whether the variable `at` lies in holds a secret in both specs, which a new Service's
/// lines name without saying which secret it is.
fn secret_in_both(at: &str, one: &Value, two: &Value) -> bool {
    let Some((map, rest)) = at.split_once("/environment/") else {
        return false;
    };
    let key = rest.split('/').next().unwrap_or(rest);
    [one, two].iter().all(|spec| {
        (spec.pointer(&format!("{map}/environment/{key}")))
            .and_then(|value| serde_json::from_value::<EnvValue>(value.clone()).ok())
            .is_some_and(|value| value.is_sealed())
    })
}

/// The fields one form of an object type declares, as `(needed, all)`.
type Form = (BTreeSet<String>, BTreeSet<String>);

/// The fields each object type of the spec declares, one entry per form
/// of an enum. A quoted tag naming the form is left out, since another form is another entry,
/// and so is a branded string's `readonly` mark.
#[derive(Default)]
struct Declared {
    seen: BTreeSet<TypeId>,
    forms: BTreeMap<String, Vec<Form>>,
}

impl TypeVisitor for Declared {
    fn visit<T: TS + 'static + ?Sized>(&mut self) {
        if !self.seen.insert(TypeId::of::<T>()) {
            return;
        }
        if T::output_path().is_some() {
            let config = Config::new();
            self.forms
                .insert(T::ident(&config), forms(&T::decl(&config)));
        }
        T::visit_dependencies(self);
    }
}

/// The fields of each outermost `{ … }` of a TypeScript declaration.
fn forms(declaration: &str) -> Vec<Form> {
    let mut text = declaration.to_owned();
    while let Some((before, rest)) = text.split_once("/*") {
        let after = rest.split_once("*/").map_or("", |(_, after)| after);
        text = format!("{before}{after}");
    }
    let mut forms = Vec::new();
    let (mut depth, mut word) = (0, String::new());
    for c in text.chars() {
        match c {
            '{' | '[' | '<' | '(' => {
                if c == '{' && depth == 0 {
                    forms.push((BTreeSet::new(), BTreeSet::new()));
                }
                depth += 1;
                word.clear();
            }
            '}' | ']' | '>' | ')' => {
                depth -= 1;
                word.clear();
            }
            ':' if depth == 1 => {
                let field = word.trim();
                let named = !field.is_empty() && !field.contains(['"', ' ']);
                if let (true, Some((needed, all))) = (named, forms.last_mut()) {
                    all.insert(field.trim_end_matches('?').to_owned());
                    if !field.ends_with('?') {
                        needed.insert(field.to_owned());
                    }
                }
                word.clear();
            }
            ',' | ';' => word.clear(),
            _ => word.push(c),
        }
    }
    forms
}

#[test]
fn every_field_of_a_spec_changed_alone_gives_a_line_or_cannot_be_staged() {
    let mut changed = BTreeMap::<(&str, String), BTreeSet<String>>::new();
    let mut silent = Vec::new();
    for (under, was, other) in [
        ("", full(0), full(1)),
        ("/container/healthcheck", configured(0), configured(1)),
    ] {
        let spec = parsed(&was).expect("the full spec");
        assert_eq!(json!(spec), was, "a field of the full spec was dropped");
        assert!(parsed(&other).is_some(), "the other full spec");
        assert!(lines_of(edits_between(&spec, &spec).unwrap()).is_empty());
        let fields = |spec: &Value| spec.pointer(under).unwrap().as_object().unwrap().clone();
        let (now, others) = (fields(&was), fields(&other));
        let read_new = lines_of_new(spec.clone());
        let mut table = Vec::new();
        for (key, value) in &now {
            changes(&format!("{under}/{key}"), value, &others[key], &mut table);
        }
        for (at, value) in table {
            let mut to = was.clone();
            let (parent, field) = at.rsplit_once('/').unwrap();
            match (to.pointer_mut(parent).unwrap(), value.clone()) {
                (Value::Object(fields), Some(value)) => drop(fields.insert(field.into(), value)),
                (Value::Object(fields), None) => drop(fields.remove(field)),
                (Value::Array(items), Some(value)) => {
                    items[field.parse::<usize>().unwrap()] = value
                }
                (Value::Array(items), None) => drop(items.remove(field.parse().unwrap())),
                (parent, _) => panic!("{parent} has no parts"),
            }
            let Some(changed_spec) = parsed(&to).filter(|to| *to != spec) else {
                continue;
            };
            changed
                .entry((under, parent.to_owned()))
                .or_default()
                .insert(field.to_owned());
            if edits_between(&spec, &changed_spec).is_ok_and(|edits| lines_of(edits).is_empty()) {
                silent.push(format!("running: {at} = {value:?}"));
            }
            if !secret_in_both(&at, &was, &to) && read_new == lines_of_new(changed_spec) {
                silent.push(format!("new: {at} = {value:?}"));
            }
        }
    }
    assert!(silent.is_empty(), "no line for:\n{}", silent.join("\n"));

    let mut declared = Declared::default();
    declared.visit::<RequestedServiceSpec>();
    assert!(declared.forms.len() > 20, "{:?}", declared.forms.keys());
    for (name, forms) in declared.forms {
        for (needed, all) in forms {
            let covered: BTreeSet<&String> = (changed.values())
                .filter(|fields| match needed.is_empty() {
                    true => fields.is_subset(&all),
                    false => needed.is_subset(fields),
                })
                .flatten()
                .collect();
            let missing: Vec<_> = all
                .iter()
                .filter(|field| !covered.contains(field))
                .collect();
            assert!(
                missing.is_empty(),
                "{name} has {missing:?}, which `full` doesn't set"
            );
        }
    }
}

fn secret(which: usize) -> Value {
    json!({ "sealed": SEALED.get(which), "scope": "shared", "key": "TOKEN" })
}

#[test]
fn a_changed_secret_in_a_pre_deploy_command_has_a_line_whatever_else_changed() {
    let with = |value: Value, command: &str, image: &str| {
        let mut spec = full(0);
        *spec.pointer_mut("/pre_deploy/environment").unwrap() = json!({ "TOKEN": value });
        *spec.pointer_mut("/pre_deploy/command").unwrap() = json!([command]);
        *spec.pointer_mut("/container/image").unwrap() = json!(image);
        parsed(&spec).unwrap()
    };
    let lines = |was: &RequestedServiceSpec, to: &RequestedServiceSpec| {
        lines_of(edits_between(was, to).unwrap())
    };
    let was = with(secret(0), "migrate", "nginx");
    assert_eq!(lines(&was, &was), Vec::<String>::new());
    let template = |which| json!({ "template": ["https://", secret(which), "@example.com/"] });
    for (was, to, said) in [
        (
            was.clone(),
            with(secret(1), "migrate", "nginx"),
            "(secret changed)",
        ),
        (
            was.clone(),
            with(secret(1), "seed", "nginx"),
            "(secret changed)",
        ),
        (
            was.clone(),
            with(secret(1), "migrate", "caddy"),
            "(secret changed)",
        ),
        (
            with(template(0), "migrate", "nginx"),
            with(template(1), "migrate", "nginx"),
            "(secret changed)",
        ),
        (
            was,
            with(
                json!("(secret, not sealed on this computer)"),
                "migrate",
                "nginx",
            ),
            "(plain text)",
        ),
    ] {
        let lines = lines(&was, &to);
        assert!(
            (lines.iter()).any(|line| line.contains("environment.TOKEN: ") && line.contains(said)),
            "{said} missing from {lines:?}"
        );
        assert!(!lines.join("\n").contains("7QJ4VRAY"), "{lines:?}");
    }
}
