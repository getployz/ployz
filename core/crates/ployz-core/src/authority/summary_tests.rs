#![expect(clippy::indexing_slicing, reason = "JSON fixtures")]

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::Namespace;
use crate::authority::{
    Approved, ApprovedChange, Mounts, Timestamp,
    birth::{Against, Before, Unknown},
    version_draft::VersionsAsked,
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

fn asked() -> VersionsAsked {
    serde_json::from_value(json!({
        "cluster": (crate::SealingPublicKey::from_bytes([9; 32])),
        "namespace": "little-finch-production",
        "volumes": {"postgres-data": {"name": "postgres-data", "unborn": true}},
        "services": [postgres("18")],
        "pins": {"ghcr.io/railwayapp-templates/postgres-ssl:18": PIN},
        "operation": "0f8fad5bd9cb469fa16570867728950e",
        "issued_at": 100_000,
        "expires_at": 700_000,
        "seed": ([7_u8; 16]),
        "against": {
            "parents": {"postgres": {"parent": "missing", "deployed": false}},
            "trusted": {},
            "containers": [],
        },
    }))
    .unwrap()
}

#[test]
fn a_new_service_reads_in_words_from_the_spec_its_exact_lines_sign() {
    let draft = asked().draft().unwrap().unwrap();
    let [summary] = draft.summaries.as_slice() else {
        panic!("one summary per service: {:?}", draft.summaries);
    };
    assert_eq!(summary.base, SummaryBase::New);
    assert_eq!(summary.changes, ["New service"]);
    assert_eq!(
        (
            summary.image.repository.as_str(),
            summary.image.tag.as_deref()
        ),
        ("ghcr.io/railwayapp-templates/postgres-ssl", Some("18"))
    );
    let digest = summary.image.digest.as_deref().unwrap();
    assert!(draft.lines[0].contains(digest), "{}", draft.lines[0]);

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
    assert_eq!(summary.placement.as_deref(), Some("Default region"));
    assert_eq!(
        summary.health.as_deref(),
        Some(
            "sh -c \"pg_isready -h 127.0.0.1 -p 5432\" every 10 s, 5 s timeout, 3 retries, up to 5 min to start"
        )
    );
    assert!(summary.other.is_empty(), "{:?}", summary.other);

    let exact = draft.lines.join("\n");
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
    assert_eq!(summary.other, ["stop_timeout_secs back to default"]);
    assert_eq!(
        summary.changes,
        [
            "Image 17 → 18",
            "1 variable added",
            "1 variable removed",
            "Volume app_postgres-data uses existing data",
            "Start command changed",
            "Health check changed",
            "1 other setting changed"
        ]
    );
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
fn an_image_someone_else_staged_shows_in_the_review_when_the_base_cant_be_checked() {
    let was = Box::new(approved(no_volume("17")));
    let summary = summary_against(
        approved(no_volume("18")),
        Before::Claimed(Unknown::Unchecked, was),
    );
    assert_eq!(summary.base, SummaryBase::Unknown);
    let image = &summary.changes[0];
    assert!(
        image.contains("17") && image.contains("18"),
        "{:?}",
        summary.changes
    );
    assert_eq!(
        summary.changes.last().map(String::as_str),
        Some("against an unchecked version")
    );
    assert!(!summary.is_unchanged());
    assert!(
        summary.health.is_some(),
        "an unchecked base still shows every setting"
    );

    let unread = summary_against(approved(no_volume("18")), Before::Unknown(Unknown::Unread));
    assert_eq!(unread.changes, ["No approved version to compare"]);
}

#[test]
fn only_a_service_as_it_was_approved_reads_as_unchanged() {
    let as_approved = |tag: &str| Before::Approved(Approved::unchecked(approved(no_volume(tag))));
    assert!(summary_against(approved(no_volume("18")), as_approved("18")).is_unchanged());
    assert!(!summary_against(approved(no_volume("18")), as_approved("17")).is_unchanged());
}

#[test]
fn a_domain_turning_its_login_on_or_off_reads_as_its_own_change() {
    let with_port = |port: Value| {
        let mut spec = no_volume("18");
        spec["ports"] = json!([port]);
        approved(spec)
    };
    let plain = json!({"mode": "ingress", "hostname": "grafana.acme.com", "load_balancer_port": 443, "container_port": 3000, "http_protocol": "https"});
    let mut gated = plain.clone();
    gated["mode"] = json!("ingress_login");
    gated["login"] = json!({"open": ["/api/health"], "user_header": "X-WEBAUTH-USER"});
    let as_approved = |spec: RequestedServiceSpec| Before::Approved(Approved::unchecked(spec));
    let on = summary_against(
        with_port(gated.clone()),
        as_approved(with_port(plain.clone())),
    );
    assert!(
        on.changes.contains(&"grafana.acme.com requires Ployz login, except /api/health, and sends who signed in as X-WEBAUTH-USER".to_owned()),
        "{:?}",
        on.changes
    );
    let off = summary_against(with_port(plain), as_approved(with_port(gated.clone())));
    assert!(
        off.changes
            .contains(&"grafana.acme.com no longer requires Ployz login".to_owned()),
        "{:?}",
        off.changes
    );
    assert!(
        summary_against(
            with_port(gated.clone()),
            as_approved(with_port(gated.clone()))
        )
        .is_unchanged()
    );
    for (before, first) in [
        (Before::New, "New service"),
        (
            Before::Unknown(Unknown::Unread),
            "No approved version to compare",
        ),
    ] {
        assert_eq!(
            summary_against(with_port(gated.clone()), before).changes,
            [
                first,
                "grafana.acme.com requires Ployz login, except /api/health, and sends who signed in as X-WEBAUTH-USER"
            ]
        );
    }
}
