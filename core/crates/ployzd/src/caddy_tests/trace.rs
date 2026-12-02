//! Trace page facts in the projection and their rendering.

use super::{HTTP, HTTPS, ingress, observation, projection};
use crate::ingress::{
    caddy::trace::{CLOUDFLARE_LINES, TRACE_PATH, ployz_headers, prelude},
    projection::IngressProjection,
    publication_trace::PublicationTrace,
};
use ployz_core::labels;
use ployz_core::{
    ContainerKind, ContainerObservation, ContainerRuntimeObservation, DeploymentLogId,
    HealthObservation, HttpProtocol, MachineId, Namespace, service_containers,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

fn machine(digit: char) -> MachineId {
    MachineId::parse(digit.to_string().repeat(32)).unwrap()
}

fn api(suffix: u8, machine_id: &MachineId, created_at: i64) -> ContainerObservation {
    let mut container = observation(
        suffix,
        machine_id,
        "api",
        Some([10, 210, 1, suffix]),
        vec![ingress("api.example", 80, HttpProtocol::Http)],
    );
    container
        .try_update(|parts| parts.created_at_unix_nanos = created_at)
        .unwrap();
    container
}

fn with(
    mut container: ContainerObservation,
    update: impl FnOnce(&mut ployz_core::ContainerObservationParts),
) -> ContainerObservation {
    container.try_update(update).unwrap();
    container
}

fn labeled(container: ContainerObservation, deploy: &str) -> ContainerObservation {
    with(container, |parts| {
        parts
            .labels
            .insert(labels::DEPLOYMENT_ID.to_owned(), deploy.to_owned());
    })
}

fn derive(containers: Vec<ContainerObservation>) -> IngressProjection {
    projection(
        &machine('a'),
        "node-a",
        &service_containers(containers),
        &BTreeMap::new(),
    )
}

fn trace(projection: &IngressProjection) -> &PublicationTrace {
    let owner = &projection
        .sites
        .iter()
        .find(|site| site.hostname.as_str() == "api.example")
        .and_then(|site| site.publication.as_ref())
        .expect("api.example is published")
        .owner;
    projection.trace(owner)
}

fn placement(entries: &[(char, usize)]) -> BTreeMap<MachineId, NonZeroUsize> {
    entries
        .iter()
        .map(|(digit, count)| (machine(*digit), NonZeroUsize::new(*count).unwrap()))
        .collect()
}

fn running(health: HealthObservation) -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running { health }
}

#[test]
fn placement_counts_every_owner_container_in_any_state_and_excludes_hooks() {
    let projection = derive(vec![
        api(1, &machine('a'), 1),
        with(api(2, &machine('a'), 2), |parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 137 };
        }),
        with(api(3, &machine('b'), 3), |parts| {
            parts.runtime = running(HealthObservation::Unhealthy);
        }),
        with(api(4, &machine('c'), 4), |parts| {
            parts.runtime = running(HealthObservation::Starting);
        }),
        with(api(5, &machine('a'), 5), |parts| {
            parts.kind = ContainerKind::PreDeployHook;
        }),
    ]);

    assert_eq!(
        trace(&projection).placement,
        placement(&[('a', 2), ('b', 1), ('c', 1)])
    );
}

#[test]
fn placement_counts_rollout_overlap_and_stopped_leftovers() {
    let projection = derive(vec![
        labeled(api(1, &machine('a'), 1), "old"),
        labeled(api(2, &machine('a'), 2), "new"),
        with(labeled(api(3, &machine('b'), 0), "older"), |parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 0 };
        }),
    ]);

    let trace = trace(&projection);
    assert_eq!(trace.placement, placement(&[('a', 2), ('b', 1)]));
    assert_eq!(trace.deploy, Some(DeploymentLogId::parse("new").unwrap()));
}

#[test]
fn placement_leaves_out_copies_rotated_out() {
    let projection = derive(vec![
        with(api(1, &machine('a'), 1), |parts| {
            parts.rotation = Some(ployz_core::CopyRotation::Out);
        }),
        api(2, &machine('a'), 2),
        api(3, &machine('b'), 3),
    ]);

    assert_eq!(
        trace(&projection).placement,
        placement(&[('a', 1), ('b', 1)])
    );
}

#[test]
fn the_deploy_is_named_by_in_copies_first_then_held_then_out() {
    let a = machine('a');
    let rotated = |n: u8, label: &str, rotation: ployz_core::CopyRotation| {
        with(labeled(api(n, &a, i64::from(n)), label), move |parts| {
            parts.rotation = Some(rotation);
        })
    };
    let held = || ployz_core::CopyRotation::Held(DeploymentLogId::parse("run").unwrap());
    let deploy = |copies| {
        let projection = derive(copies);
        trace(&projection).deploy.as_ref().map(ToString::to_string)
    };

    // A failed stop-first attempt's newer copy, held while the old one is back In.
    assert_eq!(
        deploy(vec![
            rotated(1, "served", ployz_core::CopyRotation::In),
            rotated(2, "failed", held()),
        ]),
        Some("served".to_owned())
    );
    // No copy In: the newest held one.
    assert_eq!(
        deploy(vec![
            rotated(1, "older", held()),
            rotated(2, "newer", held()),
            rotated(3, "retired", ployz_core::CopyRotation::Out),
        ]),
        Some("newer".to_owned())
    );
    // Every copy Out: the newest of them.
    assert_eq!(
        deploy(vec![
            rotated(1, "older", ployz_core::CopyRotation::Out),
            rotated(2, "newer", ployz_core::CopyRotation::Out),
        ]),
        Some("newer".to_owned())
    );
}

#[test]
fn a_retired_copy_does_not_name_the_deploy() {
    let projection = derive(vec![
        labeled(api(1, &machine('a'), 1), "served"),
        with(labeled(api(2, &machine('a'), 2), "failed"), |parts| {
            parts.rotation = Some(ployz_core::CopyRotation::Out);
        }),
    ]);

    assert_eq!(
        trace(&projection).deploy,
        Some(DeploymentLogId::parse("served").unwrap())
    );
}

#[test]
fn placement_counts_only_the_hostname_owner() {
    // The oldest publisher owns a contested hostname.
    let blog = with(api(9, &machine('b'), 9), |parts| {
        parts.namespace = Namespace::parse("blog").unwrap();
    });
    let projection = derive(vec![api(1, &machine('a'), 1), blog]);

    assert_eq!(trace(&projection).placement, placement(&[('a', 1)]));
}

#[test]
fn deploy_names_the_newest_container_even_when_it_is_stopped() {
    let projection = derive(vec![
        labeled(api(1, &machine('a'), 1), "running"),
        with(labeled(api(2, &machine('b'), 2), "crashed"), |parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 1 };
        }),
    ]);

    assert_eq!(
        trace(&projection).deploy,
        Some(DeploymentLogId::parse("crashed").unwrap())
    );
}

#[test]
fn deploy_never_borrows_an_older_sibling_s_label() {
    let unlabeled = derive(vec![
        labeled(api(1, &machine('a'), 1), "old"),
        api(2, &machine('a'), 2),
    ]);
    let malformed = derive(vec![
        labeled(api(1, &machine('a'), 1), "old"),
        labeled(api(2, &machine('a'), 2), "not a deploy id"),
    ]);

    assert_eq!(trace(&unlabeled).deploy, None);
    assert_eq!(trace(&malformed).deploy, None);
}

#[test]
fn deploy_breaks_creation_ties_by_container_id() {
    let containers = vec![
        labeled(api(2, &machine('a'), 7), "second"),
        labeled(api(1, &machine('a'), 7), "first"),
    ];
    let mut reversed = containers.clone();
    reversed.reverse();

    assert_eq!(
        trace(&derive(containers)).deploy,
        Some(DeploymentLogId::parse("second").unwrap())
    );
    assert_eq!(
        trace(&derive(reversed)).deploy,
        Some(DeploymentLogId::parse("second").unwrap())
    );
}

#[test]
fn health_changes_that_keep_endpoints_leave_the_projection_unchanged() {
    let before = derive(vec![
        api(1, &machine('a'), 1),
        with(api(2, &machine('b'), 2), |parts| {
            parts.runtime = running(HealthObservation::Starting);
        }),
        with(api(3, &machine('b'), 3), |parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 137 };
        }),
    ]);
    let after = derive(vec![
        with(api(1, &machine('a'), 1), |parts| {
            parts.runtime = running(HealthObservation::Failing);
        }),
        with(api(2, &machine('b'), 2), |parts| {
            parts.runtime = running(HealthObservation::Unhealthy);
        }),
        with(api(3, &machine('b'), 3), |parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 1 };
        }),
    ]);

    assert_eq!(before, after);
}

#[test]
fn count_and_label_changes_change_the_projection() {
    let base = || vec![labeled(api(1, &machine('a'), 1), "one")];
    let mut leftover = base();
    leftover.push(with(api(2, &machine('b'), 0), |parts| {
        parts.runtime = ContainerRuntimeObservation::Exited { code: 0 };
    }));
    let relabeled = vec![labeled(api(1, &machine('a'), 1), "two")];

    assert_ne!(derive(base()), derive(leftover));
    assert_ne!(derive(base()), derive(relabeled));
}

/// The trace page's two bodies on a site, the one for Cloudflare peers first, as Caddy
/// answers them once the listener's prelude has set the Cloudflare lines.
fn bodies(site: &[Value]) -> [String; 2] {
    let page = site
        .iter()
        .find(|route| route["match"] == json!([{"method": ["GET"], "path": [TRACE_PATH]}]))
        .expect("the site answers the trace page");
    let body = page["handle"][0]["body"].as_str().unwrap();
    let prelude = prelude();
    let handlers = prelude["handle"].as_array().unwrap();
    let cloudflare = &handlers.last().unwrap()["routes"][0];
    assert_eq!(
        cloudflare["match"][0]["remote_ip"]["ranges"][0],
        "173.245.48.0/20"
    );
    let lines = |vars: &Value| vars[CLOUDFLARE_LINES].as_str().unwrap().to_owned();
    let unset = handlers
        .iter()
        .find(|handler| handler["handler"] == "vars")
        .expect("the prelude empties the Cloudflare lines");
    let placeholder = format!("{{http.vars.{CLOUDFLARE_LINES}}}");
    assert!(body.ends_with(&placeholder), "{body}");
    [
        body.replace(&placeholder, &lines(&cloudflare["handle"][0])),
        body.replace(&placeholder, &lines(unset)),
    ]
}

fn facts(site: &[Value]) -> String {
    let [_, direct] = bodies(site);
    direct.lines().take(4).collect::<Vec<_>>().join("\n")
}

#[test]
fn sites_carry_the_trace_page_with_their_facts() {
    let config = super::config(&super::renderer_projection());
    let a = "a".repeat(32);
    let b = "b".repeat(32);
    let site = |listen, host| super::site_of(&config, listen, host);

    let ok = format!("server={a}\ndeploy=dep_7\nreplicas={a}:2,{b}:1\nstatus=ok");
    assert_eq!(facts(site(HTTP, Some("example.com"))), ok);
    assert_eq!(facts(site(HTTPS, Some("secure.example.com"))), ok);
    assert_eq!(
        facts(site(HTTP, Some("empty.example.com"))),
        format!("server={a}\ndeploy=dep_7\nreplicas={a}:2,{b}:1\nstatus=NOT_RUNNING")
    );
    for listen in [HTTP, HTTPS] {
        assert_eq!(
            facts(site(listen, None)),
            format!("server={a}\ndeploy=\nreplicas=\nstatus=NOT_DEPLOYED")
        );
    }
}

#[test]
fn trace_bodies_list_the_fixed_keys_and_end_with_a_newline() {
    let config = super::config(&super::renderer_projection());
    let facts = format!(
        "server={a}\ndeploy=dep_7\nreplicas={a}:2,{b}:1\nstatus=ok\n",
        a = "a".repeat(32),
        b = "b".repeat(32)
    );
    let direct = format!(
        "{facts}ip={{http.request.remote.host}}
http={{http.request.proto}}
tls={{ployz_trace_tls}}
sni={{ployz_trace_sni}}
request_id={{http.request.uuid}}
ts={{time.now.unix}}
"
    );
    let cloudflare = format!(
        "{direct}via=cloudflare
cf_ray={{ployz_trace_ray}}
client_ip={{http.vars.client_ip}}
"
    );

    assert_eq!(
        bodies(super::site_of(&config, HTTP, Some("example.com"))),
        [cloudflare, direct]
    );
}

#[test]
fn trace_reports_the_client_address_caddy_trusts() {
    let config = super::config(&super::renderer_projection());

    let [cloudflare, _] = bodies(super::site_of(&config, HTTP, Some("example.com")));
    assert!(
        cloudflare.contains("\nclient_ip={http.vars.client_ip}\n"),
        "{cloudflare}"
    );
    assert!(
        !cloudflare.contains("CF-Connecting-IP"),
        "only the trusted_proxies check may read the header: {cloudflare}"
    );
}

#[test]
fn every_site_and_the_error_page_set_the_ployz_headers() {
    let config = super::config(&super::renderer_projection());
    let a = machine('a');
    let headers = ployz_headers(&a);

    let mut sites = 0;
    for server in config["apps"]["http"]["servers"]
        .as_object()
        .unwrap()
        .values()
    {
        let listen = server["listen"][0].as_str().unwrap();
        let shared = super::shared(&config, listen);
        assert!(
            shared[0]["handle"].as_array().unwrap().contains(&headers),
            "{server}"
        );
        assert!(shared.contains(&prelude()), "{server}");
        for route in super::sites(&config, listen) {
            bodies(route["handle"][0]["routes"].as_array().unwrap());
            sites += 1;
        }
        assert!(
            server["errors"].to_string().contains(&headers.to_string()),
            "{server}"
        );
    }
    assert_eq!(sites, 10);
}

/// Every upstream a config proxies to.
fn upstream_dials(config: &Value) -> BTreeSet<String> {
    fn walk(value: &Value, dials: &mut BTreeSet<String>) {
        match value {
            Value::Object(object) => {
                if let Some(Value::String(dial)) = object.get("dial") {
                    dials.insert(dial.clone());
                }
                object.values().for_each(|value| walk(value, dials));
            }
            Value::Array(values) => values.iter().for_each(|value| walk(value, dials)),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    let mut dials = BTreeSet::new();
    walk(config, &mut dials);
    dials
}

#[test]
fn a_withdrawn_container_leaves_the_file_but_stays_in_the_placement() {
    let a = machine('a');
    let b = machine('b');
    let serving = vec![api(1, &a, 1), api(2, &b, 2)];
    let withdrawn = vec![
        api(1, &a, 1),
        with(api(2, &b, 2), |parts| {
            parts.runtime = ContainerRuntimeObservation::Exited { code: 0 };
        }),
    ];

    let before = super::config(&derive(serving));
    let projection = derive(withdrawn);
    let after = super::config(&projection);

    assert!(upstream_dials(&before).contains("10.210.1.2:80"));
    assert_eq!(upstream_dials(&after), ["10.210.1.1:80".to_owned()].into());
    assert_eq!(
        trace(&projection).placement,
        placement(&[('a', 1), ('b', 1)])
    );
    assert!(
        facts(super::site_of(&after, HTTP, Some("api.example")))
            .ends_with(&format!("replicas={a}:1,{b}:1\nstatus=ok"))
    );
}
