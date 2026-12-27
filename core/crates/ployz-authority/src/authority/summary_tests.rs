use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::Namespace;

const FIRST_SIGNED: &str = "First signed version";
use crate::authority::{
    Approved, ApprovedChange, Mounts, Timestamp,
    birth::{Against, Before, Held, Unknown},
};

const POSTGRES_ID: &str = "bbfa50ed-4439-4583-816a-a4131eb8e1f0";
const SEALED: &str = "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQQ==";
const PIN: &str = "ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:b0e2b5723f1aebd1d3eec685c67180049212028097\
3ca3d1c9ec77310b774e08";

fn password() -> Value {
    json!({"sealed": SEALED, "scope": {"service": POSTGRES_ID}, "key": "POSTGRES_PASSWORD"})
}

fn postgres(tag: &str) -> Value {
    json!({
        "name": "postgres",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {
            "image": format!("ghcr.io/railwayapp-templates/postgres-ssl:{tag}"),
            "pull_policy": "missing",
            "environment": {
                "DATABASE_URL": {"template": [
                    "postgresql://postgres:", password(), "@postgres.internal:5432/ployz"
                ]},
                "PGDATA": "/var/lib/postgresql/data/pgdata",
                "POSTGRES_PASSWORD": password(),
            },
            "labels": {"cloud.ployz.service.id": POSTGRES_ID},
            "healthcheck": {
                "state": "configured",
                "test": ["CMD-SHELL", "pg_isready -h 127.0.0.1 -p 5432"],
                "interval_millis": 10_000,
                "timeout_millis": 5000,
                "retries": 3,
                "start_period_millis": 300_000,
                "deadline_millis": 300_000,
            },
            "stop_timeout_secs": 30,
        },
        "placement": {"constraints": ["node.labels.region==default"]},
        "volumes": [{"reference": "data", "source": {
            "kind": "provisioned", "name": "postgres-data", "maximum_bytes": 1024
        }}],
        "mounts": [{"volume": "data", "target": "/var/lib/postgresql/data"}],
    })
}

/// A new Service as the person who signs it first reads it, its Volume born with it.
fn first_signed(service: Value) -> ApprovedChange {
    let namespace = Namespace::parse("little-finch-production").unwrap();
    let mut target = [approved(service)];
    let volumes = serde_json::from_value(json!({
        "postgres-data": {"name": "postgres-data", "unborn": true}
    }))
    .unwrap();
    let before = BTreeMap::from([(target[0].name.clone(), Before::New)]);
    let now = Timestamp::from_millis(100_000).unwrap();
    let minted = crate::authority::birth::mint(
        &mut target,
        (&namespace, &volumes, Some(&before)),
        now,
        |name| crate::authority::birth::nonce(&[7; 16], name),
        |_, _| Some(crate::MachineId::parse("1".repeat(32)).unwrap()),
    )
    .unwrap();
    let mounts = Mounts {
        namespace: &namespace,
        volumes: &volumes,
        minted: &minted,
        now,
        against: Some(Against {
            before: &before,
            held: Some(&Held::relayed(Vec::new(), Vec::new())),
        }),
    };
    let pins = BTreeMap::from([(target[0].name.clone(), PIN.to_owned())]);
    let changes = ApprovedChange::of(&target, &namespace, (&pins, &BTreeMap::new()), &mounts);
    let [change] = changes.unwrap().try_into().unwrap();
    change
}

#[test]
fn a_new_service_reads_in_words_from_the_spec_its_exact_lines_sign() {
    let change = first_signed(postgres("18"));
    let summary = &change.summary;
    assert_eq!(summary.base, SummaryBase::New);
    assert_eq!(
        labels(summary),
        [
            "Image",
            "Variables",
            "Volume",
            "Placement",
            "Health check",
            "New service"
        ]
    );
    assert_eq!(
        chips(summary, "Variables"),
        ["*DATABASE_URL", "PGDATA", "*POSTGRES_PASSWORD"]
    );
    assert_eq!(
        (
            summary.image.repository.as_str(),
            summary.image.tag.as_deref()
        ),
        ("ghcr.io/railwayapp-templates/postgres-ssl", Some("18"))
    );
    let digest = summary.image.digest.as_deref().unwrap();
    let lines = ApprovedChange {
        tag: None,
        ..change.clone()
    }
    .lines();
    assert!(lines[0].contains(digest), "{}", lines[0]);

    let names: Vec<&str> = summary
        .variables
        .iter()
        .map(|view| view.name.as_str())
        .collect();
    assert_eq!(names, ["DATABASE_URL", "PGDATA", "POSTGRES_PASSWORD"]);
    let sealed = VariablePart::Sealed {
        key: "POSTGRES_PASSWORD".to_owned(),
        service: Some("postgres".to_owned()),
        service_id: None,
    };
    assert_eq!(summary.variables[2].value, std::slice::from_ref(&sealed));
    assert_eq!(summary.variables[0].value[1], sealed);

    let [storage] = summary.storage.as_slice() else {
        panic!("{:?}", summary.storage);
    };
    assert_eq!(
        (
            storage.volume.as_str(),
            storage.target.as_str(),
            storage.fresh
        ),
        ("postgres-data", "/var/lib/postgresql/data", true)
    );
    assert_eq!(
        value(summary, "Volume").1,
        "/var/lib/postgresql/data, read-write, new"
    );
    assert_eq!(summary.placement.as_deref(), Some("Default region"));
    assert_eq!(
        summary.health.as_deref(),
        Some(
            "sh -c \"pg_isready -h 127.0.0.1 -p 5432\" every 10 s, 5 s timeout, 3 retries, up to 5 min to start"
        )
    );

    let exact = lines.join("\n");
    for signed in [
        POSTGRES_ID,
        "stop_timeout_secs 30",
        "node.labels.region==default",
        "deadline_millis",
    ] {
        assert!(exact.contains(signed), "{signed} in {exact}");
    }
}

fn approved(spec: Value) -> RequestedServiceSpec {
    serde_json::from_value(spec).unwrap()
}

#[test]
fn an_update_reads_as_what_differs_from_the_approved_version() {
    let mut was = postgres("17");
    was["container"]["image"] = json!(format!(
        "ghcr.io/railwayapp-templates/postgres-ssl:17@sha256:{}",
        "1".repeat(64)
    ));
    was["container"]["environment"]
        .as_object_mut()
        .unwrap()
        .remove("PGDATA");
    was["container"]["environment"]["OLD"] = json!("gone");
    was["container"]["stop_timeout_secs"] = json!(60);
    was["container"]["command"] = json!(["postgres", "-c", "max_connections 200"]);
    was["container"]["healthcheck"]["retries"] = json!(4);
    let mut now = approved(postgres("18"));
    now.container.image = PIN.to_owned();
    now.container.command = ["postgres", "-c", "max_connections", "200"]
        .map(String::from)
        .to_vec();
    let before = BTreeMap::from([(
        now.name.clone(),
        Before::Approved(Approved::unchecked(approved(was))),
    )]);
    let namespace = Namespace::parse("app").unwrap();
    let mounts = Mounts {
        against: Some(Against {
            before: &before,
            held: None,
        }),
        ..Mounts::unnamed(Timestamp::from_millis(0).unwrap())
    };
    let pins = BTreeMap::new();
    let [change] = ApprovedChange::of(&[now], &namespace, (&pins, &BTreeMap::new()), &mounts)
        .unwrap()
        .try_into()
        .unwrap();
    let summary = change.summary;
    assert_eq!(summary.base, SummaryBase::Update);
    assert_eq!(summary.image.was.as_deref(), Some("17"));
    let changed: Vec<(&str, Option<VariableChange>)> = (summary.variables.iter())
        .map(|view| (view.name.as_str(), view.change))
        .collect();
    assert_eq!(
        changed,
        [
            ("OLD", Some(VariableChange::Removed)),
            ("PGDATA", Some(VariableChange::Added))
        ]
    );
    assert_eq!(summary.placement, None);
    assert_eq!(
        summary.command.as_deref(),
        Some("postgres -c max_connections 200")
    );
    assert!(
        summary
            .health
            .as_deref()
            .is_some_and(|health| health.contains("3 retries"))
    );
    assert_eq!(
        labels(&summary),
        [
            "Volume",
            "Image",
            "Variables",
            "Start command",
            "Health check",
            "Stop grace period"
        ]
    );
    assert_eq!(summary.rows[0].risk, RowRisk::Loss, "{:?}", summary.rows[0]);
    assert_eq!(
        value(&summary, "Image"),
        (
            Some("ghcr.io/railwayapp-templates/postgres-ssl:17"),
            "ghcr.io/railwayapp-templates/postgres-ssl:18",
            Some("b0e2b5723f1a")
        )
    );
    assert_eq!(chips(&summary, "Variables"), ["-OLD", "+PGDATA"]);
    assert_eq!(
        value(&summary, "Stop grace period"),
        (Some("1 min"), "30 s", None)
    );
}

fn labels(summary: &ChangeSummary) -> Vec<&str> {
    summary.rows.iter().map(|row| row.label.as_str()).collect()
}

fn row<'a>(summary: &'a ChangeSummary, label: &str) -> &'a SummaryRow {
    (summary.rows.iter())
        .find(|row| row.label == label)
        .unwrap_or_else(|| panic!("no {label} row in {:#?}", summary.rows))
}

fn value<'a>(
    summary: &'a ChangeSummary,
    label: &str,
) -> (Option<&'a str>, &'a str, Option<&'a str>) {
    match &row(summary, label).shows {
        RowShows::Value {
            before,
            after,
            digest,
            ..
        } => (before.as_deref(), after.as_str(), digest.as_deref()),
        shows @ (RowShows::Chips { .. }
        | RowShows::Configs { .. }
        | RowShows::Ports { .. }
        | RowShows::Note) => panic!("{label} shows {shows:?}"),
    }
}

fn chips(summary: &ChangeSummary, label: &str) -> Vec<String> {
    let RowShows::Chips { chips } = &row(summary, label).shows else {
        panic!("{label} shows no chips");
    };
    (chips.iter())
        .map(|chip| {
            let mark = match chip.mark {
                Some(VariableChange::Added) => "+",
                Some(VariableChange::Changed) => "~",
                Some(VariableChange::Removed) => "-",
                None => "",
            };
            let sealed = if chip.sealed { "*" } else { "" };
            format!("{sealed}{mark}{}", chip.text)
        })
        .collect()
}

fn reads_as_words(summary: &ChangeSummary) {
    let text = serde_json::to_value(&summary.rows).unwrap();
    let mut strings = Vec::new();
    collect_strings(&text, &mut strings);
    for string in strings {
        assert!(
            !string.contains('{') && !string.contains('['),
            "{string} in {:#?}",
            summary.rows
        );
    }
}

fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| collect_strings(item, out)),
        Value::Object(fields) => fields
            .values()
            .for_each(|field| collect_strings(field, out)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn no_volume(tag: &str) -> Value {
    let mut spec = postgres(tag);
    let fields = spec.as_object_mut().unwrap();
    fields.remove("volumes");
    fields.remove("mounts");
    spec
}

fn summary_against(now: RequestedServiceSpec, before: Before) -> ChangeSummary {
    let namespace = Namespace::parse("app").unwrap();
    let before = BTreeMap::from([(now.name.clone(), before)]);
    let mounts = Mounts {
        against: Some(Against {
            before: &before,
            held: None,
        }),
        ..Mounts::unnamed(Timestamp::from_millis(0).unwrap())
    };
    let pins = BTreeMap::new();
    let [change] = ApprovedChange::of(&[now], &namespace, (&pins, &BTreeMap::new()), &mounts)
        .unwrap()
        .try_into()
        .unwrap();
    change.summary
}

#[test]
fn a_base_cloud_claims_but_no_key_checks_shows_every_setting() {
    let was = Box::new(approved(no_volume("17")));
    let summary = summary_against(
        approved(no_volume("18")),
        Before::Claimed(Unknown::Unchecked, was),
    );
    assert_eq!(summary.base, SummaryBase::Unknown);
    assert_eq!(
        value(&summary, "Image").0,
        None,
        "a claimed base Cloud relays is not compared with"
    );
    assert_eq!(
        summary.rows.last().map(|row| row.label.as_str()),
        Some(FIRST_SIGNED)
    );
    assert!(!summary.is_unchanged());
    assert!(
        summary.health.is_some(),
        "an unchecked base still shows every setting"
    );

    let unread = summary_against(approved(no_volume("18")), Before::Unknown(Unknown::Unread));
    assert_eq!(
        unread
            .rows
            .last()
            .map(|row| (row.label.as_str(), &row.shows)),
        Some((FIRST_SIGNED, &RowShows::Note))
    );
    assert_eq!(value(&unread, "Image").0, None);
}

#[test]
fn a_volume_reads_with_its_access_and_subpath() {
    let mut spec = postgres("18");
    spec["mounts"][0]["read_only"] = json!(true);
    spec["mounts"][0]["subpath"] = json!("pgdata");
    assert_eq!(
        value(&first_signed(spec).summary, "Volume").1,
        "/var/lib/postgresql/data, subpath pgdata, read-only, new"
    );
}

#[test]
fn only_a_service_as_it_was_approved_reads_as_unchanged() {
    let as_approved = |tag: &str| Before::Approved(Approved::unchecked(approved(no_volume(tag))));
    assert!(summary_against(approved(no_volume("18")), as_approved("18")).is_unchanged());
    assert!(!summary_against(approved(no_volume("18")), as_approved("17")).is_unchanged());
}

fn with_ports(ports: Value) -> RequestedServiceSpec {
    let mut spec = no_volume("18");
    spec["ports"] = ports;
    approved(spec)
}

fn as_approved(spec: RequestedServiceSpec) -> Before {
    Before::Approved(Approved::unchecked(spec))
}

fn grafana() -> Value {
    json!({"mode": "ingress", "hostname": "grafana.acme.com", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https"})
}

fn gated(login: Value) -> Value {
    let mut port = grafana();
    port["mode"] = json!("ingress_login");
    port["login"] = login;
    port
}

#[test]
fn a_domain_turning_its_login_on_or_off_reads_as_its_own_change() {
    let login = gated(json!({"open": ["/api/health"], "user_header": "X-WEBAUTH-USER"}));
    let on = summary_against(
        with_ports(json!([&login])),
        as_approved(with_ports(json!([grafana()]))),
    );
    assert_eq!(
        labels(&on),
        ["Open paths", "Ployz login", "Sends who signed in as"]
    );
    assert_eq!(row(&on, "Open paths").risk, RowRisk::Warning);
    assert_eq!(
        row(&on, "Open paths").subject.as_deref(),
        Some("grafana.acme.com")
    );
    assert_eq!(chips(&on, "Open paths"), ["+/api/health"]);
    assert_eq!(value(&on, "Ployz login"), (Some("off"), "on", None));
    assert_eq!(row(&on, "Ployz login").risk, RowRisk::None);
    assert_eq!(chips(&on, "Sends who signed in as"), ["+X-WEBAUTH-USER"]);
    reads_as_words(&on);

    let off = summary_against(
        with_ports(json!([grafana()])),
        as_approved(with_ports(json!([&login]))),
    );
    assert_eq!(labels(&off), ["Ployz login"]);
    assert_eq!(value(&off, "Ployz login"), (Some("on"), "off", None));
    assert_eq!(row(&off, "Ployz login").risk, RowRisk::Warning);

    assert!(
        summary_against(
            with_ports(json!([&login])),
            as_approved(with_ports(json!([&login])))
        )
        .is_unchanged()
    );
    for (before, note) in [
        (Before::New, "New service"),
        (Before::Unknown(Unknown::Unread), FIRST_SIGNED),
    ] {
        let summary = summary_against(with_ports(json!([&login])), before);
        assert_eq!(
            summary.rows.last().map(|row| row.label.as_str()),
            Some(note)
        );
        assert_eq!(value(&summary, "Ployz login"), (None, "on", None));
        assert_eq!(chips(&summary, "Open paths"), ["/api/health"]);
    }
}

#[test]
fn a_new_public_domain_beside_a_gated_one_is_a_warning() {
    let mut shell = grafana();
    shell["hostname"] = json!("shell.acme.com");
    let gate = gated(json!({}));
    let both = with_ports(json!([&gate, &shell]));
    for before in [as_approved(with_ports(json!([&gate]))), Before::New] {
        let summary = summary_against(both.clone(), before);
        let public = (summary.rows.iter())
            .find(|row| {
                row.label == "Ployz login" && row.subject.as_deref() == Some("shell.acme.com")
            })
            .expect("a row for the public domain");
        assert_eq!(public.risk, RowRisk::Warning);
        reads_as_words(&summary);
    }
    assert!(summary_against(both.clone(), as_approved(both)).is_unchanged());
}

#[test]
fn a_login_held_to_fewer_paths_or_opened_wider_is_a_warning() {
    let everywhere = with_ports(json!([gated(json!({}))]));
    let admin = with_ports(json!([gated(json!({"only": ["/admin/*"]}))]));
    let narrowed = summary_against(admin.clone(), as_approved(everywhere.clone()));
    assert_eq!(
        value(&narrowed, "Ployz login"),
        (Some("on"), "/admin/* only", None)
    );
    assert_eq!(row(&narrowed, "Ployz login").risk, RowRisk::Warning);
    let widened = summary_against(everywhere, as_approved(admin));
    assert_eq!(row(&widened, "Ployz login").risk, RowRisk::None);

    let one = with_ports(json!([gated(json!({"open": ["/a"]}))]));
    let two = with_ports(json!([gated(json!({"open": ["/a", "/webhook/*"]}))]));
    let opened = summary_against(two.clone(), as_approved(one.clone()));
    assert_eq!(chips(&opened, "Open paths"), ["+/webhook/*"]);
    assert_eq!(row(&opened, "Open paths").risk, RowRisk::Warning);
    let closed = summary_against(one, as_approved(two));
    assert_eq!(chips(&closed, "Open paths"), ["-/webhook/*"]);
    assert_eq!(row(&closed, "Open paths").risk, RowRisk::None);
}

#[test]
fn a_changed_port_shows_as_a_table_row_and_a_new_domain_warns() {
    let mut moved = grafana();
    moved["container_port"] = json!(8080);
    let shop = json!({"mode": "ingress", "hostname": "shop.acme.com", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https"});
    let summary = summary_against(
        with_ports(json!([moved, shop])),
        as_approved(with_ports(json!([grafana()]))),
    );
    assert_eq!(labels(&summary), ["Ports"]);
    let RowShows::Ports { ports } = &row(&summary, "Ports").shows else {
        panic!("{:?}", summary.rows);
    };
    let read: Vec<(&str, &str, &str, &str, Option<VariableChange>)> = (ports.iter())
        .map(|port| {
            (
                port.hostname.as_str(),
                port.public.as_str(),
                port.container.as_str(),
                port.protocol.as_str(),
                port.mark,
            )
        })
        .collect();
    assert_eq!(
        read,
        [
            (
                "grafana.acme.com",
                "443",
                "3000",
                "https",
                Some(VariableChange::Removed)
            ),
            (
                "grafana.acme.com",
                "443",
                "8080",
                "https",
                Some(VariableChange::Added)
            ),
            (
                "shop.acme.com",
                "443",
                "3000",
                "https",
                Some(VariableChange::Added)
            ),
        ]
    );
    assert_eq!(row(&summary, "Ports").risk, RowRisk::Warning);
    reads_as_words(&summary);
}

fn with_configs(files: &[(&str, &str)]) -> RequestedServiceSpec {
    let mut spec = no_volume("18");
    spec["configs"] = (files.iter())
        .map(|(name, text)| json!({"name": name, "content": text.as_bytes()}))
        .collect();
    spec["container"]["config_mounts"] = (files.iter())
        .map(|(name, _)| json!({"config_name": name, "target": format!("/etc/sentry/{name}")}))
        .collect();
    approved(spec)
}

#[test]
fn a_config_reads_by_its_file_name_with_the_lines_that_changed() {
    let was = "redis:\n  host: redis.internal\n  port: 6379\nmail: off\nlog: info\na: 1\nb: 2\nworkers: 4\ntimeout: 30\n";
    let now = "redis:\n  host: redis.shop.internal\n  port: 6379\nmail: off\nlog: info\na: 1\nb: 2\nworkers: 4\ntimeout: 60\n";
    let summary = summary_against(
        with_configs(&[("config.yml", now), ("sentry.conf.py", "SENTRY = 1\n")]),
        as_approved(with_configs(&[("config.yml", was)])),
    );
    assert_eq!(labels(&summary), ["Configs", "Config mounts"]);
    assert_eq!(
        chips(&summary, "Config mounts"),
        ["+sentry.conf.py at /etc/sentry/sentry.conf.py"]
    );
    let RowShows::Configs { files } = &row(&summary, "Configs").shows else {
        panic!("{:?}", summary.rows);
    };
    let names: Vec<(&str, Option<VariableChange>)> = (files.iter())
        .map(|file| (file.name.as_str(), file.mark))
        .collect();
    assert_eq!(
        names,
        [
            ("config.yml", Some(VariableChange::Changed)),
            ("sentry.conf.py", Some(VariableChange::Added))
        ]
    );
    let lines: Vec<(DiffSign, &str)> = (files[0].lines.iter())
        .map(|line| (line.sign, line.text.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (DiffSign::Kept, "redis:"),
            (DiffSign::Removed, "  host: redis.internal"),
            (DiffSign::Added, "  host: redis.shop.internal"),
            (DiffSign::Kept, "  port: 6379"),
            (DiffSign::Kept, "mail: off"),
            (DiffSign::Gap, ""),
            (DiffSign::Kept, "b: 2"),
            (DiffSign::Kept, "workers: 4"),
            (DiffSign::Removed, "timeout: 30"),
            (DiffSign::Added, "timeout: 60"),
        ]
    );
    reads_as_words(&summary);

    let files = [("config.yml", now), ("extra.yml", "a: 1\n")];
    let mut moved = serde_json::to_value(with_configs(&files)).unwrap();
    moved["container"]["config_mounts"] =
        json!([{"config_name": "config.yml", "target": "/etc/config.yml", "mode": 0o600}]);
    let summary = summary_against(approved(moved), as_approved(with_configs(&files)));
    assert_eq!(labels(&summary), ["Config mounts"]);
    assert_eq!(
        chips(&summary, "Config mounts"),
        [
            "+config.yml at /etc/config.yml, mode 0600",
            "-config.yml at /etc/sentry/config.yml",
            "-extra.yml at /etc/sentry/extra.yml"
        ]
    );
}

#[test]
fn a_sealed_variable_change_warns_and_names_only_its_key() {
    let mut was = no_volume("18");
    was["container"]["environment"]["LOG_LEVEL"] = json!("info");
    let mut now = was.clone();
    now["container"]["environment"]["LOG_LEVEL"] = json!("debug");
    now["container"]["environment"]
        .as_object_mut()
        .unwrap()
        .remove("POSTGRES_PASSWORD");
    let summary = summary_against(approved(now), as_approved(approved(was.clone())));
    assert_eq!(
        chips(&summary, "Variables"),
        ["~LOG_LEVEL", "*-POSTGRES_PASSWORD"]
    );
    assert_eq!(row(&summary, "Variables").risk, RowRisk::Warning);
    assert!(
        !serde_json::to_string(&summary.rows)
            .unwrap()
            .contains(SEALED)
    );

    let mut plain = was.clone();
    plain["container"]["environment"]["LOG_LEVEL"] = json!("debug");
    let summary = summary_against(approved(plain), as_approved(approved(was.clone())));
    assert_eq!(chips(&summary, "Variables"), ["~LOG_LEVEL"]);
    assert_eq!(row(&summary, "Variables").risk, RowRisk::None);

    let mut unsealed = was.clone();
    unsealed["container"]["environment"]["POSTGRES_PASSWORD"] = json!("hunter22");
    let summary = summary_against(approved(unsealed), as_approved(approved(was.clone())));
    assert_eq!(chips(&summary, "Variables"), ["~POSTGRES_PASSWORD"]);
    assert_eq!(row(&summary, "Variables").risk, RowRisk::Warning);

    let hooked = |environment: Value| {
        let mut spec = was.clone();
        spec["pre_deploy"] = json!({"command": ["migrate"], "environment": environment});
        approved(spec)
    };
    let summary = summary_against(
        hooked(json!({"MODE": "fast", "TOKEN": password()})),
        as_approved(hooked(json!({"MODE": "slow"}))),
    );
    assert_eq!(labels(&summary), ["Pre-deploy variables"]);
    assert_eq!(
        chips(&summary, "Pre-deploy variables"),
        ["~MODE", "*+TOKEN"]
    );
    assert_eq!(row(&summary, "Pre-deploy variables").risk, RowRisk::Warning);
    assert!(
        !serde_json::to_string(&summary.rows)
            .unwrap()
            .contains(SEALED)
    );
}

#[test]
fn a_new_build_of_the_same_tag_reads_by_its_digests() {
    let pinned = |hex: char| {
        let mut spec = no_volume("18");
        spec["container"]["image"] = json!(format!(
            "ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:{}",
            hex.to_string().repeat(64)
        ));
        approved(spec)
    };
    let summary = summary_against(pinned('b'), as_approved(pinned('a')));
    assert_eq!(
        value(&summary, "Image"),
        (Some("aaaaaaaaaaaa"), "bbbbbbbbbbbb", None)
    );
    let image = row(&summary, "Image");
    assert_eq!(
        image.subject.as_deref(),
        Some("ghcr.io/railwayapp-templates/postgres-ssl:18")
    );
    assert!(
        matches!(&image.shows, RowShows::Value { full: Some(full), .. }
            if *full == format!("sha256:{}", "b".repeat(64))),
        "{image:?}"
    );
}

fn diff(was: &str, now: &str) -> Vec<(DiffSign, String, bool)> {
    let summary = summary_against(
        with_configs(&[("app.conf", now)]),
        as_approved(with_configs(&[("app.conf", was)])),
    );
    let RowShows::Configs { files } = &row(&summary, "Configs").shows else {
        panic!("{:?}", summary.rows);
    };
    (files[0].lines.iter())
        .map(|line| (line.sign, line.text.clone(), line.unterminated))
        .collect()
}

#[test]
fn a_config_changing_only_its_line_endings_shows_the_lines_that_changed() {
    let line = |sign, text: &str, unterminated| (sign, text.to_owned(), unterminated);
    assert_eq!(
        diff("a: 1\nb: 2\n", "a: 1\nb: 2"),
        [
            line(DiffSign::Kept, "a: 1", false),
            line(DiffSign::Removed, "b: 2", false),
            line(DiffSign::Added, "b: 2", true),
        ]
    );
    assert_eq!(
        diff("a: 1\n", "a: 1\r\n"),
        [
            line(DiffSign::Removed, "a: 1", false),
            line(DiffSign::Added, r"a: 1\r", false),
        ]
    );
    assert_eq!(
        diff("a: 1\\r\n", "a: 1\r\n"),
        [
            line(DiffSign::Removed, r"a: 1\\r", false),
            line(DiffSign::Added, r"a: 1\r", false),
        ]
    );
}

#[test]
fn a_config_line_shows_its_control_and_bidi_characters_as_escapes() {
    let lines = diff(
        "allow: admin\n",
        "allow: \u{202e}nimda\u{2066}\u{1b}[2K\u{9b}1A\tx\u{2028}y\n",
    );
    assert_eq!(
        lines.last().map(|(_, text, _)| text.as_str()),
        Some(r"allow: \u{202e}nimda\u{2066}\u{1b}[2K\u{9b}1A\tx\u{2028}y")
    );
    for (_, text, _) in &lines {
        assert!(
            !text.chars().any(|c| c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}')),
            "{text:?}"
        );
    }
}

fn sourced(repository: &str, git_ref: &str) -> ChangeSummary {
    use crate::authority::{CommitSha, PolicyDigest, ReviewedSource, SignedSource};
    let spec = approved(no_volume("18"));
    let source = ReviewedSource {
        repository: repository.to_owned(),
        source: SignedSource {
            repository_id: 7,
            repository: repository.to_owned(),
            git_ref: git_ref.to_owned(),
            commit: CommitSha::parse("3f2a91c0d4e5f60718293a4b5c6d7e8f90a1b2c3").unwrap(),
            policy: PolicyDigest::from_bytes([0; 32]),
        },
    };
    let namespace = Namespace::parse("app").unwrap();
    let before = BTreeMap::from([(spec.name.clone(), Before::New)]);
    let mounts = Mounts {
        against: Some(Against {
            before: &before,
            held: None,
        }),
        ..Mounts::unnamed(Timestamp::from_millis(0).unwrap())
    };
    let sources = BTreeMap::from([(spec.name.clone(), source)]);
    let [change] = ApprovedChange::of(&[spec], &namespace, (&BTreeMap::new(), &sources), &mounts)
        .unwrap()
        .try_into()
        .unwrap();
    change.summary
}

#[test]
fn a_commit_reads_with_the_repository_and_ref_it_came_from() {
    let main = sourced("acme/web", "main");
    assert_eq!(
        row(&main, "Commit").shows,
        RowShows::Value {
            before: None,
            after: "acme/web on main at 3f2a91c0d4e5".to_owned(),
            digest: None,
            full: Some("3f2a91c0d4e5f60718293a4b5c6d7e8f90a1b2c3".to_owned()),
        }
    );
    assert_ne!(
        row(&main, "Commit"),
        row(&sourced("evil/web", "main"), "Commit")
    );
    assert_ne!(
        row(&main, "Commit"),
        row(&sourced("acme/web", "release"), "Commit")
    );
}

#[test]
fn a_volume_change_on_a_privileged_service_leaves_host_access_alone() {
    let privileged = |bytes: u64| {
        let mut spec = postgres("18");
        spec["container"]["privileged"] = json!(true);
        spec["volumes"][0]["source"]["maximum_bytes"] = json!(bytes);
        approved(spec)
    };
    let summary = summary_against(privileged(2048), as_approved(privileged(1024)));
    assert!(
        !labels(&summary).contains(&"Host access"),
        "{:#?}",
        summary.rows
    );
}

#[test]
fn every_other_setting_reads_in_words() {
    let mut was = no_volume("18");
    was["container"]["labels"]["team"] = json!("web");
    let mut now = was.clone();
    now["container"]["labels"]["team"] = json!("shop");
    now["container"]["stop_timeout_secs"] = json!(90);
    now["container"]["cap_add"] = json!(["NET_ADMIN"]);
    let summary = summary_against(approved(now), as_approved(approved(was)));
    assert_eq!(
        value(&summary, "Stop grace period"),
        (Some("30 s"), "90 s", None)
    );
    assert_eq!(value(&summary, "Label"), (Some("web"), "shop", None));
    assert_eq!(chips(&summary, "Host access"), ["+adds NET_ADMIN"]);
    assert_eq!(row(&summary, "Host access").risk, RowRisk::Warning);

    let host_port = |bind: Value| {
        let mut spec = no_volume("18");
        spec["ports"] = json!([{"mode": "host", "bind": bind, "published_port": 9000, "container_port": 9000, "transport_protocol": "tcp"}]);
        approved(spec)
    };
    let all = json!({"kind": "all"});
    let loopback = json!({"kind": "address", "address": "127.0.0.1"});
    let widened = summary_against(host_port(all.clone()), as_approved(host_port(loopback)));
    assert_eq!(chips(&widened, "Host access"), ["~host port 9000"]);
    assert_eq!(row(&widened, "Host access").risk, RowRisk::Warning);
    assert!(summary_against(host_port(all.clone()), as_approved(host_port(all))).is_unchanged());
    assert_eq!(row(&summary, "Label").subject.as_deref(), Some("team"));
    assert_eq!(summary.rows[0].label, "Host access");
    assert_eq!(summary.rows[0].risk, RowRisk::Warning);
    reads_as_words(&summary);
}

#[test]
fn a_hook_reads_as_host_access_only_when_it_reaches_the_host() {
    let hooked = |privileged: bool| {
        let mut spec = no_volume("18");
        spec["pre_deploy"] = json!({"command": ["migrate"], "privileged": privileged});
        approved(spec)
    };
    let contained = summary_against(hooked(false), Before::New);
    assert!(
        !labels(&contained).contains(&"Host access"),
        "{:#?}",
        contained.rows
    );
    assert!(
        contained.rows.iter().all(|row| row.risk == RowRisk::None),
        "{:#?}",
        contained.rows
    );
    assert_eq!(value(&contained, "Pre-deploy command").1, "migrate");

    let privileged = summary_against(hooked(true), Before::New);
    assert_eq!(
        chips(&privileged, "Host access"),
        ["hook migrate", "privileged hook"]
    );
    assert_eq!(row(&privileged, "Host access").risk, RowRisk::Warning);

    let widened = summary_against(hooked(true), as_approved(hooked(false)));
    assert_eq!(row(&widened, "Host access").risk, RowRisk::Warning);

    let inheriting = |command: &str| {
        let mut spec = no_volume("18");
        spec["container"]["privileged"] = json!(true);
        spec["pre_deploy"] = json!({"command": [command]});
        approved(spec)
    };
    let rehooked = summary_against(inheriting("seed"), as_approved(inheriting("migrate")));
    assert_eq!(
        chips(&rehooked, "Host access"),
        ["+hook seed", "-hook migrate"]
    );
    assert_eq!(row(&rehooked, "Host access").risk, RowRisk::Warning);

    let capable = |privileged: bool| {
        let mut spec = no_volume("18");
        spec["container"]["cap_add"] = json!(["NET_ADMIN"]);
        spec["pre_deploy"] = json!({"command": ["migrate"], "privileged": privileged});
        approved(spec)
    };
    let escalated = summary_against(capable(true), as_approved(capable(false)));
    assert!(chips(&escalated, "Host access").contains(&"+privileged hook".to_owned()));
    assert_eq!(row(&escalated, "Host access").risk, RowRisk::Warning);
}
