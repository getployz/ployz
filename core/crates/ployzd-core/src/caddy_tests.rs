use super::{CONFIG_FILE, CaddyAdmin, Error, config, render};
use crate::{
    corrosion::{CertificateChallenge, CertificateRow},
    ingress::{
        ApplyError, apply_caddy,
        error_page::ErrorPage,
        projection::IngressProjection,
        tests::{renderer_projection, test_material},
    },
};
use ployz_core::{
    AdvertisedEndpoint, CertificateHost, ContainerAddress, ContainerId, ContainerKind,
    ContainerObservation, ContainerRuntimeObservation, CopyRotation, HOSTNAME_VERIFY_PATH,
    HealthObservation, HostBind, HttpProtocol, INGRESS_VERIFY_PATH, IngressHost, MACHINE_API_PORT,
    Machine, MachineId, MachineName, Namespace, PortPublication, ProxyRoutes, ResolvedServiceSpec,
    ServiceContainer, ServiceId, ServiceName, TransportProtocol, WireGuardPublicKey, proxy_routes,
    service_containers, tunnel_origin_listener,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;

#[path = "caddy_tests/trace.rs"]
mod trace;
#[path = "caddy_tests/watcher.rs"]
mod watcher;

pub(super) const HTTP: &str = ":80";
pub(super) const HTTPS: &str = ":443";

fn projection(
    local_machine: &MachineId,
    machine_name: &str,
    containers: &[ServiceContainer],
    certificates: &BTreeMap<CertificateHost, CertificateRow>,
) -> IngressProjection {
    let machine = Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: *local_machine,
        name: MachineName::parse(machine_name).unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };
    derive(&machine, containers, certificates)
}

fn derive(
    machine: &Machine,
    containers: &[ServiceContainer],
    certificates: &BTreeMap<CertificateHost, CertificateRow>,
) -> IngressProjection {
    let routes = proxy_routes(containers, |_| false, &ProxyRoutes::new());
    IngressProjection::derive(machine, containers, certificates, &routes)
}

fn config_for(
    local_machine: &MachineId,
    machine_name: &str,
    containers: &[ServiceContainer],
    certificates: &BTreeMap<CertificateHost, CertificateRow>,
) -> Value {
    config(&projection(
        local_machine,
        machine_name,
        containers,
        certificates,
    ))
}

/// The server that listens on `listen`.
fn server<'a>(config: &'a Value, listen: &str) -> &'a Value {
    config["apps"]["http"]["servers"]
        .as_object()
        .unwrap()
        .values()
        .find(|server| server["listen"][0] == listen)
        .unwrap_or_else(|| panic!("no server listens on {listen}"))
}

fn shared<'a>(config: &'a Value, listen: &str) -> &'a [Value] {
    let routes = server(config, listen)["routes"].as_array().unwrap();
    let sites = routes
        .iter()
        .position(|route| route["terminal"] == true)
        .unwrap_or(routes.len());
    &routes[..sites]
}

fn sites<'a>(config: &'a Value, listen: &str) -> impl Iterator<Item = &'a Value> {
    server(config, listen)["routes"]
        .as_array()
        .unwrap()
        .iter()
        .skip(shared(config, listen).len())
}

fn site<'a>(config: &'a Value, listen: &str, host: Option<&str>) -> Option<&'a [Value]> {
    sites(config, listen)
        .find(|route| match host {
            Some(host) => route["match"] == json!([{"host": [host]}]),
            None => route.get("match").is_none(),
        })
        .map(|route| {
            assert_eq!(route["terminal"], true, "{route}");
            route["handle"][0]["routes"].as_array().unwrap().as_slice()
        })
}

fn site_of<'a>(config: &'a Value, listen: &str, host: Option<&str>) -> &'a [Value] {
    site(config, listen, host).unwrap_or_else(|| panic!("no site for {host:?} on {listen}"))
}

/// The same from a rendered config, as JSON text.
pub(super) fn site_text(config: &str, listen: &str, host: Option<&str>) -> Option<String> {
    let config: Value = serde_json::from_str(config).unwrap();
    site(&config, listen, host).map(|routes| Value::from(routes.to_vec()).to_string())
}

/// What a site answers once nothing before it matched.
fn answer(site: &[Value]) -> &Value {
    &site.last().unwrap()["handle"][0]
}

fn answers_with(site: &[Value], page: ErrorPage) -> bool {
    *answer(site) == ErrorPage::route(page)["handle"][0]
}

/// The upstreams a site proxies to, in order.
fn upstreams(site: &[Value]) -> Vec<&str> {
    let proxy = answer(site);
    if proxy["handler"] != "reverse_proxy" {
        return Vec::new();
    }
    proxy["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|upstream| upstream["dial"].as_str().unwrap())
        .collect()
}

/// Each path a `handle` route of the site matches, in the order Caddy tries them.
fn handle_paths(site: &[Value]) -> Vec<&str> {
    site.iter()
        .filter_map(|route| route["match"][0]["path"][0].as_str())
        .collect()
}

/// The certificate and key files the HTTPS listener pins for `host`.
fn pinned(config: &Value, host: &str) -> Option<(String, String)> {
    let policy = server(config, HTTPS)["tls_connection_policies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|policy| policy["match"]["sni"] == json!([host]))?;
    let tag = &policy["certificate_selection"]["any_tag"][0];
    let file = config["apps"]["tls"]["certificates"]["load_files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["tags"][0] == *tag)
        .expect("a policy's tag names a loaded file");
    Some((
        file["certificate"].as_str().unwrap().to_owned(),
        file["key"].as_str().unwrap().to_owned(),
    ))
}

/// The file stem of every certificate a rendered config loads.
pub(super) fn pinned_stems(config: &str) -> BTreeSet<String> {
    let config: Value = serde_json::from_str(config).unwrap();
    config["apps"]["tls"]["certificates"]["load_files"]
        .as_array()
        .map(|files| {
            files
                .iter()
                .filter_map(|file| {
                    let path = file["certificate"].as_str()?;
                    Some(
                        path.strip_prefix("/config/caddy/certs/")?
                            .strip_suffix(".crt")?
                            .to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap().to_owned()
}

async fn reconcile<A: CaddyAdmin>(
    machine: &Machine,
    observations: &[ContainerObservation],
    certificates: &BTreeMap<CertificateHost, CertificateRow>,
    config_file: &Path,
    admin: Option<&A>,
) -> Result<(), Error> {
    let projection = derive(
        machine,
        &service_containers(observations.iter().cloned()),
        certificates,
    );
    apply_caddy(&projection, &super::Marker::fresh(), config_file, admin)
        .await
        .map_err(|(ApplyError::BeforeServing(error) | ApplyError::AfterServing(error, _))| error)
}
#[test]
fn automatic_sites_render_routes_and_health_endpoint() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let remote = MachineId::parse("b".repeat(32)).unwrap();
    let observations = vec![
        observation(
            2,
            &remote,
            "api",
            Some([10, 210, 2, 2]),
            vec![ingress("example.com", 80, HttpProtocol::Http)],
        ),
        observation(
            1,
            &local,
            "api",
            Some([10, 210, 1, 2]),
            vec![ingress("example.com", 80, HttpProtocol::Http)],
        ),
    ];
    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &BTreeMap::new(),
    );
    for listen in [HTTP, HTTPS] {
        assert_eq!(
            server(&config, listen)["automatic_https"],
            json!({"disable": true})
        );
    }
    // An unknown hostname a pinned wildcard covers gets 404 over HTTPS too, not an empty 200.
    let unknown = site_of(&config, HTTPS, None);
    assert!(answers_with(unknown, ErrorPage::NotDeployed), "{unknown:?}");
    let health = site_of(&config, HTTP, None);
    assert!(answers_with(health, ErrorPage::NotDeployed));
    assert_eq!(
        handle_paths(health),
        [
            HOSTNAME_VERIFY_PATH,
            "/.well-known/ployz/trace",
            INGRESS_VERIFY_PATH
        ]
    );
    let site = site_of(&config, HTTP, Some("example.com"));
    assert_eq!(upstreams(site), ["10.210.1.2:80", "10.210.2.2:80"]);
    assert!(
        site[0]["handle"]
            .as_array()
            .unwrap()
            .contains(&json!({"handler": "log_append", "key": "upstream", "value": "{http.reverse_proxy.upstream.hostport}"}))
    );
    // Both the catch-all and a hostname's own site answer the hostname verify probe, ahead of the app.
    for routes in [health, site] {
        let verify = routes
            .iter()
            .find(|route| route["match"][0]["path"][0] == HOSTNAME_VERIFY_PATH)
            .expect("the verify probe");
        assert!(
            verify.to_string().contains(&format!(r#""body":"{local}""#)),
            "{verify}"
        );
    }
}

#[test]
fn every_reverse_proxy_balances_by_load_dials_briefly_and_bounds_the_wait_for_headers() {
    let config = config(&renderer_projection());
    let origin = tunnel_origin_listener();

    let mut proxies = 0;
    for listen in [HTTP, HTTPS, origin.as_str()] {
        for route in sites(&config, listen) {
            let proxy = answer(route["handle"][0]["routes"].as_array().unwrap());
            if proxy["handler"] != "reverse_proxy" {
                continue;
            }
            proxies += 1;
            assert_eq!(
                proxy["load_balancing"],
                json!({"selection_policy": {"policy": "least_conn"}, "retries": 3})
            );
            assert_eq!(
                proxy["health_checks"],
                json!({"passive": {"fail_duration": 30_000_000_000_u64, "max_fails": 2}})
            );
            assert_eq!(
                proxy["transport"],
                json!({"protocol": "http", "dial_timeout": 500_000_000, "response_header_timeout": 60_000_000_000_u64})
            );
        }
    }
    assert!(proxies >= 4, "{config}");
}

#[test]
fn multi_region_upstreams_weight_local_region_first_and_single_region_keeps_least_conn() {
    let proxy_id = MachineId::parse("1".repeat(32)).unwrap();
    let peer_eu_id = MachineId::parse("2".repeat(32)).unwrap();
    let peer_us_id = MachineId::parse("3".repeat(32)).unwrap();
    let eu = ployz_core::Region::parse("eu").unwrap();
    let us = ployz_core::Region::parse("us").unwrap();

    let proxy_machine = Machine {
        labels: [("region".parse().unwrap(), "eu".parse().unwrap())].into(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: proxy_id,
        name: MachineName::parse("eu-1").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };

    let port = || {
        vec![PortPublication::Ingress {
            hostname: IngressHost::parse("app.example.com").unwrap(),
            container_port: std::num::NonZeroU16::new(8080).unwrap(),
            http_protocol: HttpProtocol::Http,
            login: None,
            load_balancer_port: std::num::NonZeroU16::new(80).unwrap(),
        }]
    };
    let containers = service_containers([
        observation(1, &peer_us_id, "api", Some([10, 210, 3, 2]), port()),
        observation(2, &peer_eu_id, "api", Some([10, 210, 2, 2]), port()),
    ]);
    let routes = proxy_routes(&containers, |_| false, &ProxyRoutes::new());
    let mixed_regions = BTreeMap::from([
        (proxy_id, eu.clone()),
        (peer_eu_id, eu.clone()),
        (peer_us_id, us),
    ]);
    let mixed = config(&IngressProjection::derive_with_regions(
        &proxy_machine,
        &containers,
        &BTreeMap::new(),
        &routes,
        &mixed_regions,
    ));
    let route = site(&mixed, HTTP, Some("app.example.com")).unwrap();
    let proxy = answer(route);
    assert_eq!(
        proxy["upstreams"],
        json!([{"dial": "10.210.2.2:8080"}, {"dial": "10.210.3.2:8080"}])
    );
    assert_eq!(
        proxy["load_balancing"]["selection_policy"],
        json!({"policy": "weighted_round_robin", "weights": [100, 1]})
    );

    // When every upstream is in the same region, keep least_conn unchanged.
    let single_regions = BTreeMap::from([
        (proxy_id, eu.clone()),
        (peer_eu_id, eu.clone()),
        (peer_us_id, eu),
    ]);
    let single = config(&IngressProjection::derive_with_regions(
        &proxy_machine,
        &containers,
        &BTreeMap::new(),
        &routes,
        &single_regions,
    ));
    let route = site(&single, HTTP, Some("app.example.com")).unwrap();
    let proxy = answer(route);
    assert_eq!(
        proxy["load_balancing"]["selection_policy"],
        json!({"policy": "least_conn"})
    );
}

#[test]
fn a_route_retries_past_its_fenced_upstreams_onto_a_live_one() {
    let (max_fails, most_fenced) = (super::MAX_FAILS, ployz_core::FENCED_RETIREMENTS);
    for upstreams in 1..=16 {
        let attempts = super::retries(upstreams) + 1;
        assert!(
            attempts <= max_fails * most_fenced + 1,
            "{upstreams} upstreams: {attempts} attempts"
        );
        for fenced in 0..=most_fenced.min(upstreams - 1) {
            assert!(
                attempts > max_fails * fenced,
                "{upstreams} upstreams, {fenced} fenced: {attempts} attempts"
            );
        }
    }
}

#[test]
fn every_site_answers_failures_with_the_error_page() {
    let config = config(&renderer_projection());
    let origin = tunnel_origin_listener();

    for listen in [HTTP, HTTPS, origin.as_str()] {
        let errors = &server(&config, listen)["errors"]["routes"];
        assert_eq!(
            errors.as_array().unwrap().len(),
            1,
            "one error route serves every site"
        );
        assert!(errors[0].get("match").is_none(), "{errors}");
        let text = errors.to_string();
        for code in [
            "NOT_RUNNING",
            "NOT_DEPLOYED",
            "NO_RESPONSE",
            "INTERNAL_ERROR",
        ] {
            assert!(text.contains(code), "{code}");
        }
        // An HTTP/2 authority isn't validated like an HTTP/1 Host, so the page only shows a
        // safe copy.
        assert_eq!(
            text.matches("{http.request.host}").count(),
            1,
            "only the sanitizing map reads the raw host"
        );
        assert!(
            text.find("*json*").unwrap() < text.find("*text/html*").unwrap(),
            "a client that accepts JSON at all gets JSON"
        );
    }
}

#[test]
fn only_cloudflare_peers_may_set_the_client_address() {
    let config = config(&renderer_projection());

    let mut expected = ployz_core::CLOUDFLARE_RANGES.to_vec();
    expected.sort_unstable();
    for listen in [HTTP, HTTPS] {
        let server = server(&config, listen);
        let mut ranges = server["trusted_proxies"]["ranges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|range| range.as_str().unwrap())
            .collect::<Vec<_>>();
        ranges.sort_unstable();
        assert_eq!(
            ranges, expected,
            "every Cloudflare range, each once, on {listen}"
        );
        assert_eq!(server["client_ip_headers"], json!(["CF-Connecting-IP"]));
    }

    let site = site_of(&config, HTTP, Some("example.com"));
    assert_eq!(
        answer(site)["headers"]["request"]["set"],
        json!({
            "X-Forwarded-For": ["{http.vars.client_ip}"],
            "X-Real-Ip": ["{http.vars.client_ip}"],
            "X-Forwarded-Host": ["{http.request.hostport}"],
            "X-Forwarded-Proto": ["{http.request.scheme}"],
        }),
        "forwarded headers from a trusted peer never reach the app"
    );
    assert!(
        !answer(site).to_string().contains("CF-Connecting-IP"),
        "an app behind Ployz may forward its headers to a site behind Cloudflare"
    );
    // A peer Caddy doesn't trust may not pass Cloudflare's header on.
    for listen in [HTTP, HTTPS, tunnel_origin_listener().as_str()] {
        let shared = shared(&config, listen);
        assert!(
            shared.contains(&json!({
                "match": [{"not": [{"vars": {"trusted_proxy": ["true"]}}]}],
                "handle": [{"handler": "headers", "request": {"delete": ["CF-Connecting-IP"]}}],
            })),
            "{shared:?}"
        );
    }
}

#[test]
fn only_the_request_file_names_the_visitor() {
    let config = config(&renderer_projection());
    let logs = &config["logging"]["logs"];
    let deletes = |logger: &Value, fields: &[&str]| {
        assert_eq!(logger["encoder"]["format"], "filter", "{logger}");
        for field in fields {
            assert_eq!(
                logger["encoder"]["fields"][*field],
                json!({"filter": "delete"}),
                "{field}: {logger}"
            );
        }
    };

    deletes(&logs["default"], &super::VISITOR_FIELDS);
    deletes(&logs["default"], &super::CONNECTION_FIELDS);
    let excluded = logs["default"]["exclude"].as_array().unwrap();
    assert!(
        excluded.contains(&json!("http.stdlib")) && excluded.contains(&json!("events")),
        "handshake errors and TLS events name the client where no filter reaches: {excluded:?}"
    );
    assert_eq!(
        logs["ployz_requests"],
        json!({
            "writer": {
                "output": "file",
                "filename": "/run/ingress/requests/access.log",
                "roll_size_mb": 10,
                "roll_keep": 1,
                "roll_gzip": false,
                "mode": "0600",
            },
            "include": ["http.log.access.ployz_requests"],
        })
    );
    let origin = tunnel_origin_listener();
    for listen in [HTTP, HTTPS, origin.as_str()] {
        let server_logs = &server(&config, listen)["logs"];
        let default = server_logs["default_logger_name"].as_str().unwrap();
        deletes(&logs[default], &super::VISITOR_FIELDS);
        assert!(
            excluded.contains(&json!(format!("http.log.access.{default}"))),
            "a request lands in exactly one log: {listen}"
        );
        for (host, published) in [
            ("example.com", listen != HTTPS),
            ("empty.example.com", listen != HTTPS),
            ("secure.example.com", true),
        ] {
            assert_eq!(
                server_logs["logger_names"][host] == json!(["ployz_requests"]),
                published,
                "{host} on {listen}: {server_logs}"
            );
        }
    }
    let site = site_of(&config, HTTP, Some("example.com"));
    for (key, value) in [("namespace", "app"), ("service", "api")] {
        assert!(
            site[0]["handle"]
                .as_array()
                .unwrap()
                .contains(&json!({"handler": "log_append", "key": key, "value": value})),
            "{key}"
        );
    }
}

#[test]
fn shared_renderer_projection_drives_caddy() {
    let config = config(&renderer_projection());

    assert!(answers_with(
        site_of(&config, HTTP, Some("empty.example.com")),
        ErrorPage::NotRunning
    ));
    assert_eq!(
        upstreams(site_of(&config, HTTP, Some("example.com"))),
        ["10.210.1.2:8080", "10.210.2.2:8080"]
    );
    let (cert, key) = pinned(&config, "secure.example.com").expect("https pin");
    assert!(cert.ends_with(".crt") && key.ends_with(".key"));
}

#[test]
fn projection_resolves_route_endpoints_and_certificate() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let remote = MachineId::parse("b".repeat(32)).unwrap();
    let mut local_container = observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("example.com", 8080, HttpProtocol::Http)],
    );
    local_container
        .try_update(|parts| parts.created_at_unix_nanos = 1)
        .unwrap();
    let mut remote_container = observation(
        2,
        &remote,
        "api",
        Some([10, 210, 2, 2]),
        vec![ingress("example.com", 8080, HttpProtocol::Http)],
    );
    remote_container
        .try_update(|parts| parts.created_at_unix_nanos = 2)
        .unwrap();
    let material = test_material();
    let challenge = CertificateChallenge::parse(
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .unwrap();
    let certificates = BTreeMap::from([(
        CertificateHost::parse("example.com").unwrap(),
        CertificateRow::from_parts(
            Some((material.clone(), ployz_core::ClusterRoute::Direct)),
            Some(challenge.clone()),
        ),
    )]);

    let projection = projection(
        &local,
        "node-a",
        &service_containers([remote_container, local_container]),
        &certificates,
    );

    let site = projection.sites.first().unwrap();
    let publication = site.publication.as_ref().unwrap();
    assert_eq!(site.hostname.as_str(), "example.com");
    assert_eq!(publication.owner.to_string(), "app/api");
    assert!(publication.https.is_none());
    assert_eq!(
        publication
            .http
            .as_ref()
            .unwrap()
            .iter()
            .map(|endpoint| (endpoint.address.0, endpoint.port.get()))
            .collect::<Vec<_>>(),
        [
            ("10.210.1.2".parse().unwrap(), 8080),
            ("10.210.2.2".parse().unwrap(), 8080)
        ]
    );
    let certificate = site.certificate.as_ref().unwrap();
    assert_eq!(certificate.challenge.as_ref(), Some(&challenge));
    assert_eq!(certificate.material.as_ref(), Some(&material));
}

#[test]
fn unpublished_service_does_not_change_the_ingress_projection() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let empty = projection(&local, "node-a", &[], &BTreeMap::new());
    let unrelated = service_containers([observation(
        1,
        &local,
        "worker",
        Some([10, 210, 1, 2]),
        Vec::new(),
    )]);

    assert_eq!(
        projection(&local, "node-a", &unrelated, &BTreeMap::new()),
        empty
    );
}
#[test]
fn contested_custom_hostname_keeps_one_qualified_service_upstream_set() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let mut shop_old = observation(
        1,
        &local,
        "web",
        Some([10, 210, 1, 2]),
        vec![ingress("api.example.com", 80, HttpProtocol::Http)],
    );
    shop_old
        .try_update(|parts| {
            parts.namespace = Namespace::parse("shop").unwrap();
            parts.created_at_unix_nanos = 1;
        })
        .unwrap();
    let mut shop_rollout = observation(
        3,
        &local,
        "web",
        Some([10, 210, 1, 3]),
        vec![ingress("api.example.com", 80, HttpProtocol::Http)],
    );
    shop_rollout
        .try_update(|parts| {
            parts.namespace = Namespace::parse("shop").unwrap();
            parts.created_at_unix_nanos = 3;
        })
        .unwrap();
    let mut blog = observation(
        2,
        &local,
        "web",
        Some([10, 210, 2, 2]),
        vec![ingress("api.example.com", 80, HttpProtocol::Http)],
    );
    blog.try_update(|parts| {
        parts.namespace = Namespace::parse("blog").unwrap();
        parts.created_at_unix_nanos = 2;
    })
    .unwrap();

    let config = config_for(
        &local,
        "node-a",
        &service_containers(vec![blog, shop_rollout, shop_old]),
        &BTreeMap::new(),
    );

    assert_eq!(
        upstreams(site_of(&config, HTTP, Some("api.example.com"))),
        ["10.210.1.2:80", "10.210.1.3:80"]
    );
    assert!(
        !config.to_string().contains("10.210.2.2"),
        "loser must not join the winner's upstream pool: {config}"
    );
    let origin = tunnel_origin_listener();
    for listen in [HTTP, origin.as_str()] {
        let hosts = server(&config, listen)["routes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|route| route["match"] == json!([{"host": ["api.example.com"]}]))
            .count();
        assert_eq!(hosts, 1, "{listen}");
    }
}

#[test]
fn proxy_owner_may_disagree_across_observation_sets_and_converges_when_they_match() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let mut shop = observation(
        1,
        &local,
        "web",
        Some([10, 210, 1, 2]),
        vec![ingress("api.example.com", 80, HttpProtocol::Http)],
    );
    shop.try_update(|parts| {
        parts.namespace = Namespace::parse("shop").unwrap();
        parts.created_at_unix_nanos = 1;
    })
    .unwrap();
    let mut blog = observation(
        2,
        &local,
        "web",
        Some([10, 210, 2, 2]),
        vec![ingress("api.example.com", 80, HttpProtocol::Http)],
    );
    blog.try_update(|parts| {
        parts.namespace = Namespace::parse("blog").unwrap();
        parts.created_at_unix_nanos = 2;
    })
    .unwrap();

    let file = |observations: Vec<ContainerObservation>| {
        render(&projection(
            &local,
            "node-a",
            &service_containers(observations),
            &BTreeMap::new(),
        ))
    };
    let shop_only = file(vec![shop.clone()]);
    let blog_only = file(vec![blog.clone()]);
    assert!(shop_only.contains("10.210.1.2:80"), "{shop_only}");
    assert!(!shop_only.contains("10.210.2.2"), "{shop_only}");
    assert!(blog_only.contains("10.210.2.2:80"), "{blog_only}");
    assert!(!blog_only.contains("10.210.1.2"), "{blog_only}");
    assert_ne!(shop_only, blog_only);

    let together = file(vec![blog.clone(), shop.clone()]);
    let together_again = file(vec![shop, blog]);
    assert_eq!(together, together_again);
    assert!(together.contains("10.210.1.2:80"), "{together}");
    assert!(!together.contains("10.210.2.2"), "{together}");
}

#[test]
fn https_site_with_material_pins_tls_paths() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![
            ingress("example.com", 80, HttpProtocol::Http),
            ingress("secure.example.com", 8443, HttpProtocol::Https),
        ],
    )];
    let certificates = BTreeMap::from([(
        CertificateHost::parse("secure.example.com").unwrap(),
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        ),
    )]);

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );

    let (cert, key) = pinned(&config, "secure.example.com").expect("https pin");
    assert!(
        cert.starts_with("/config/caddy/certs/") && cert.ends_with(".crt") && key.ends_with(".key"),
        "{cert} {key}"
    );
    assert_eq!(
        upstreams(site_of(&config, HTTPS, Some("secure.example.com"))),
        ["10.210.1.2:8443"]
    );
    assert_eq!(
        upstreams(site_of(&config, HTTP, Some("example.com"))),
        ["10.210.1.2:80"]
    );
    assert!(pinned(&config, "example.com").is_none());
}

#[test]
fn published_wildcard_serves_covered_https_sites_over_acme_material() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![
            ingress("api.apps.example.com", 8443, HttpProtocol::Https),
            ingress("web.apps.example.com", 8443, HttpProtocol::Https),
            ingress("deep.web.apps.example.com", 8443, HttpProtocol::Https),
            ingress("plain.apps.example.com", 80, HttpProtocol::Http),
        ],
    )];
    let pair = rcgen::generate_simple_self_signed(["*.apps.example.com".to_owned()]).unwrap();
    let wildcard = crate::corrosion::CertificateMaterial::parse(
        pair.cert.pem(),
        pair.signing_key.serialize_pem(),
    )
    .unwrap();
    let certificates = BTreeMap::from([
        (
            CertificateHost::parse("*.apps.example.com").unwrap(),
            CertificateRow::Published(wildcard.clone()),
        ),
        (
            CertificateHost::parse("web.apps.example.com").unwrap(),
            CertificateRow::issued(test_material(), ployz_core::ClusterRoute::Direct),
        ),
    ]);
    let projection = projection(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );
    let material = |hostname: &str| {
        projection
            .sites
            .iter()
            .find(|site| site.hostname.as_str() == hostname)
            .and_then(|site| site.material().cloned())
    };
    assert_eq!(material("api.apps.example.com"), Some(wildcard.clone()));
    assert_eq!(material("web.apps.example.com"), Some(wildcard));
    assert_eq!(material("deep.web.apps.example.com"), None);
    assert_eq!(material("plain.apps.example.com"), None);
    assert!(
        projection
            .sites
            .iter()
            .all(|site| !site.hostname.as_str().starts_with('*'))
    );

    let config = config(&projection);
    assert!(
        pinned(&config, "api.apps.example.com").is_some(),
        "{config}"
    );
    assert!(
        !config.to_string().contains("*.apps.example.com"),
        "{config}"
    );
}

#[test]
fn changing_material_changes_the_pin_paths() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
    )];
    let containers = service_containers(observations);
    let first = config_for(
        &local,
        "node-a",
        &containers,
        &BTreeMap::from([(
            CertificateHost::parse("secure.example.com").unwrap(),
            CertificateRow::from_parts(
                Some((test_material(), ployz_core::ClusterRoute::Direct)),
                None,
            ),
        )]),
    );
    let second = config_for(
        &local,
        "node-a",
        &containers,
        &BTreeMap::from([(
            CertificateHost::parse("secure.example.com").unwrap(),
            CertificateRow::from_parts(
                Some((test_material(), ployz_core::ClusterRoute::Direct)),
                None,
            ),
        )]),
    );

    assert_ne!(
        pinned(&first, "secure.example.com"),
        pinned(&second, "secure.example.com")
    );
}

/// Caddy keeps a cached certificate's tags across loads, so a tag that moved to another
/// file would select a different hostname's certificate after a site is removed.
#[test]
fn a_hostnames_tag_does_not_move_when_another_site_goes() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let site = |suffix, host: &str| {
        observation(
            suffix,
            &local,
            host.split('.').next().unwrap(),
            Some([10, 210, 1, suffix + 1]),
            vec![ingress(host, 8443, HttpProtocol::Https)],
        )
    };
    let row = |material| {
        CertificateRow::from_parts(Some((material, ployz_core::ClusterRoute::Direct)), None)
    };
    let a_material = test_material();
    let certificates = BTreeMap::from([
        (
            CertificateHost::parse("a.example.test").unwrap(),
            row(a_material.clone()),
        ),
        (
            CertificateHost::parse("longer.example.test").unwrap(),
            row(test_material()),
        ),
    ]);
    let tag = |config: &Value| {
        server(config, HTTPS)["tls_connection_policies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|policy| policy["match"]["sni"] == json!(["a.example.test"]))
            .map(|policy| policy["certificate_selection"]["any_tag"].clone())
    };

    let both = config_for(
        &local,
        "node-a",
        &service_containers([site(1, "a.example.test"), site(2, "longer.example.test")]),
        &certificates,
    );
    let alone = config_for(
        &local,
        "node-a",
        &service_containers([site(1, "a.example.test")]),
        &BTreeMap::from([(
            CertificateHost::parse("a.example.test").unwrap(),
            row(a_material),
        )]),
    );

    assert_eq!(tag(&both), tag(&alone));
    assert!(tag(&both).is_some());
}

#[test]
fn absent_material_renders_no_https_site() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
    )];
    let containers = service_containers(observations);
    let without = config_for(&local, "node-a", &containers, &BTreeMap::new());
    let unrelated = BTreeMap::from([(
        CertificateHost::parse("other.example.com").unwrap(),
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        ),
    )]);
    let with_unrelated = config_for(&local, "node-a", &containers, &unrelated);

    assert!(without["apps"].get("tls").is_none(), "{without}");
    assert!(site(&without, HTTPS, Some("secure.example.com")).is_none());
    // The catch-all policy keeps :443 speaking TLS with nothing pinned.
    assert_eq!(
        server(&without, HTTPS)["tls_connection_policies"],
        json!([{}])
    );
    // Another hostname's material adds its own site and nothing for this one.
    assert!(site(&with_unrelated, HTTPS, Some("secure.example.com")).is_none());
    assert!(pinned(&with_unrelated, "other.example.com").is_some());
    assert_eq!(
        with_unrelated["apps"]["tls"]["certificates"]["load_files"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{with_unrelated}"
    );
}

#[test]
fn pinned_material_whose_last_route_is_gone_answers_https_like_http() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let certificates = BTreeMap::from([(
        CertificateHost::parse("secure.example.com").unwrap(),
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        ),
    )]);
    let routed = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
    )];
    let before = config_for(&local, "node-a", &service_containers(routed), &certificates);
    let after = config_for(&local, "node-a", &[], &certificates);

    let pin = pinned(&after, "secure.example.com").expect("the material stays pinned");
    assert_eq!(pinned(&before, "secure.example.com"), Some(pin));
    let https = site_of(&after, HTTPS, Some("secure.example.com"));
    assert!(answers_with(https, ErrorPage::NotDeployed), "{https:?}");
    assert!(
        site(&after, HTTP, Some("secure.example.com")).is_none(),
        "{after}"
    );
}

#[test]
fn a_covering_wildcard_replaces_the_own_material_of_a_hostname_whose_last_route_is_gone() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("api.apps.example.com", 8443, HttpProtocol::Https)],
    )];
    let pair = rcgen::generate_simple_self_signed(["*.apps.example.com".to_owned()]).unwrap();
    let wildcard = crate::corrosion::CertificateMaterial::parse(
        pair.cert.pem(),
        pair.signing_key.serialize_pem(),
    )
    .unwrap();
    // web.apps' issued row predates the wildcard; nothing renews it once covered.
    let certificates = BTreeMap::from([
        (
            CertificateHost::parse("*.apps.example.com").unwrap(),
            CertificateRow::Published(wildcard.clone()),
        ),
        (
            CertificateHost::parse("web.apps.example.com").unwrap(),
            CertificateRow::issued(test_material(), ployz_core::ClusterRoute::Direct),
        ),
    ]);
    let projection = projection(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );
    let web = projection
        .sites
        .iter()
        .find(|site| site.hostname.as_str() == "web.apps.example.com")
        .unwrap();
    assert_eq!(web.pinned(), Some(&wildcard));

    let config = config(&projection);
    let stem = crate::ingress::certificates::certificate_file_stem(&web.hostname, &wildcard);
    let (cert, _) = pinned(&config, "web.apps.example.com").expect("web.apps is pinned");
    assert!(cert.contains(&stem), "{cert}");
    let https = site_of(&config, HTTPS, Some("web.apps.example.com"));
    assert!(answers_with(https, ErrorPage::NotDeployed), "{https:?}");
}

#[test]
fn an_http_only_hostname_with_material_keeps_proxying_and_pins_nothing() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("plain.example.com", 80, HttpProtocol::Http)],
    )];
    let certificates = BTreeMap::from([(
        CertificateHost::parse("plain.example.com").unwrap(),
        CertificateRow::issued(test_material(), ployz_core::ClusterRoute::Direct),
    )]);

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );

    assert!(site(&config, HTTPS, Some("plain.example.com")).is_none());
    assert!(config["apps"].get("tls").is_none(), "{config}");
    assert_eq!(
        upstreams(site_of(&config, HTTP, Some("plain.example.com"))),
        ["10.210.1.2:80"]
    );
}

#[test]
fn a_challenge_beside_material_with_no_route_is_answered_and_https_answers_not_deployed() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let challenge = CertificateChallenge::parse(
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .unwrap();
    let certificates = BTreeMap::from([(
        CertificateHost::parse("secure.example.com").unwrap(),
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            Some(challenge),
        ),
    )]);

    let config = config_for(&local, "node-a", &[], &certificates);

    let http = site_of(&config, HTTP, Some("secure.example.com"));
    assert!(
        handle_paths(http)
            .contains(&"/.well-known/acme-challenge/LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0"),
        "{http:?}"
    );
    assert!(answers_with(http, ErrorPage::NotDeployed), "{http:?}");
    assert!(pinned(&config, "secure.example.com").is_some());
    let https = site_of(&config, HTTPS, Some("secure.example.com"));
    assert!(answers_with(https, ErrorPage::NotDeployed), "{https:?}");
}

#[test]
fn pending_challenge_is_answered_on_the_http_site() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
    )];
    let certificates = BTreeMap::from([(
        CertificateHost::parse("secure.example.com").unwrap(),
        CertificateRow::from_parts(
            None,
            Some(CertificateChallenge::parse(
                "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
                "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ).unwrap()),
        ),
    )]);

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );

    let http = site_of(&config, HTTP, Some("secure.example.com"));
    let challenge = http
        .iter()
        .find(|route| {
            route["match"][0]["path"][0]
                == "/.well-known/acme-challenge/LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0"
        })
        .expect("the challenge handle");
    assert_eq!(
        challenge["handle"][0]["routes"][0]["handle"][0],
        json!({
            "handler": "static_response",
            "status_code": 200,
            "body": "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        })
    );
    assert!(answers_with(http, ErrorPage::NotDeployed), "{http:?}");
    assert!(site(&config, HTTPS, Some("secure.example.com")).is_none());
}

#[test]
fn https_only_hostname_redirects_http_but_keeps_its_challenge_and_verify_probe() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![
            ingress("both.example.com", 80, HttpProtocol::Http),
            ingress("both.example.com", 8443, HttpProtocol::Https),
            ingress("secure.example.com", 8443, HttpProtocol::Https),
        ],
    )];
    let issued = || Some((test_material(), ployz_core::ClusterRoute::Direct));
    let certificates = BTreeMap::from([
        (
            CertificateHost::parse("both.example.com").unwrap(),
            CertificateRow::from_parts(issued(), None),
        ),
        (
            CertificateHost::parse("secure.example.com").unwrap(),
            CertificateRow::from_parts(
                issued(),
                Some(CertificateChallenge::parse(
                    "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
                    "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                ).unwrap()),
            ),
        ),
    ]);

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );

    let http = site_of(&config, HTTP, Some("secure.example.com"));
    // The redirect runs last, after the challenge and verify handles.
    assert_eq!(
        http.last().unwrap()["handle"][0]["routes"][0]["handle"],
        json!([
            {"handler": "headers", "response": {"set": {"Cache-Control": ["max-age=300"]}}},
            {"handler": "static_response", "status_code": 308, "headers": {"Location": ["https://{http.request.host}{http.request.uri}"]}},
        ]),
        "{http:?}"
    );
    assert!(upstreams(http).is_empty(), "{http:?}");
    assert_eq!(
        handle_paths(http)[..2],
        [
            "/.well-known/acme-challenge/LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
            HOSTNAME_VERIFY_PATH
        ]
    );
    let https = site_of(&config, HTTPS, Some("secure.example.com"));
    assert_eq!(upstreams(https), ["10.210.1.2:8443"]);
    assert!(!Value::from(https.to_vec()).to_string().contains("308"));

    let both = site_of(&config, HTTP, Some("both.example.com"));
    assert_eq!(upstreams(both), ["10.210.1.2:80"]);
    assert!(
        !Value::from(both.to_vec()).to_string().contains("308"),
        "{both:?}"
    );
}

#[test]
fn a_certificate_error_serves_no_https_site() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
    )];
    let certificates = BTreeMap::from([(
        CertificateHost::parse("secure.example.com").unwrap(),
        CertificateRow::from_parts(None, None).with_error(
            "Ingress Hostname secure.example.com resolves to 198.51.100.10; it should resolve to 192.0.2.1.",
        ),
    )]);

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &certificates,
    );

    assert!(site(&config, HTTPS, Some("secure.example.com")).is_none());
    assert!(config["apps"].get("tls").is_none(), "{config}");
    assert!(!config.to_string().contains("198.51.100.10"), "{config}");
}

#[test]
fn automatic_sites_exclude_hook_containers() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![
        observation(
            1,
            &local,
            "api",
            Some([10, 210, 1, 2]),
            vec![ingress("api.example", 80, HttpProtocol::Http)],
        ),
        {
            let mut hook = observation(
                2,
                &local,
                "api",
                Some([10, 210, 1, 4]),
                vec![ingress("hook.example", 80, HttpProtocol::Http)],
            );
            hook.try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
                .unwrap();
            hook
        },
    ];

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &BTreeMap::new(),
    );
    assert_eq!(
        upstreams(site_of(&config, HTTP, Some("api.example"))),
        ["10.210.1.2:80"]
    );
    assert!(!config.to_string().contains("10.210.1.4"));
    assert!(!config.to_string().contains("hook.example"));
}

#[test]
fn automatic_sites_keep_unreachable_hosts_and_omit_host_ports() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let ports = vec![PortPublication::Host {
        bind: HostBind::All,
        published_port: 80.try_into().unwrap(),
        container_port: 80.try_into().unwrap(),
        transport_protocol: TransportProtocol::Tcp,
    }];
    let observations = [
        observation(
            7,
            &local,
            "missing",
            None,
            vec![ingress("missing.example", 80, HttpProtocol::Http)],
        ),
        observation(8, &local, "transport", Some([10, 210, 1, 8]), ports),
        observation(
            9,
            &local,
            "web",
            Some([10, 210, 1, 9]),
            vec![ingress(
                "web.opaque.ployz.example",
                8080,
                HttpProtocol::Http,
            )],
        ),
    ];

    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &BTreeMap::new(),
    );
    assert!(handle_paths(site_of(&config, HTTP, None)).contains(&INGRESS_VERIFY_PATH));
    assert!(answers_with(
        site_of(&config, HTTP, Some("missing.example")),
        ErrorPage::NotRunning
    ));
    assert_eq!(
        upstreams(site_of(&config, HTTP, Some("web.opaque.ployz.example"))),
        ["10.210.1.9:8080"]
    );
    assert!(
        !config.to_string().contains("10.210.1.8"),
        "no host port is an upstream"
    );
    assert!(
        serde_json::from_value::<PortPublication>(json!({
            "mode": "ingress",
            "hostname": "invalid.example",
            "load_balancer_port": 0,
            "container_port": 0,
            "http_protocol": "http"
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<PortPublication>(json!({
            "mode": "ingress",
            "hostname": "",
            "load_balancer_port": 80,
            "container_port": 8080,
            "http_protocol": "http"
        }))
        .is_err()
    );
}

#[test]
fn published_hosts_without_healthy_replicas_answer_not_running() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let healthy = observation(
        1,
        &local,
        "healthy",
        Some([10, 210, 1, 2]),
        vec![ingress("healthy.example", 80, HttpProtocol::Http)],
    );
    let mut stopped = observation(
        2,
        &local,
        "stopped",
        Some([10, 210, 1, 3]),
        vec![ingress("stopped.example", 80, HttpProtocol::Http)],
    );
    stopped
        .try_update(|parts| parts.runtime = ContainerRuntimeObservation::Exited { code: 137 })
        .unwrap();
    let mut unhealthy = observation(
        3,
        &local,
        "unhealthy",
        Some([10, 210, 1, 4]),
        vec![ingress("unhealthy.example", 80, HttpProtocol::Http)],
    );
    unhealthy
        .try_update(|parts| {
            parts.runtime = ContainerRuntimeObservation::Running {
                health: HealthObservation::Unhealthy,
            }
        })
        .unwrap();

    let config = config_for(
        &local,
        "node-a",
        &service_containers([healthy, stopped, unhealthy]),
        &BTreeMap::new(),
    );

    let healthy = site_of(&config, HTTP, Some("healthy.example"));
    assert_eq!(upstreams(healthy), ["10.210.1.2:80"]);
    for hostname in ["stopped.example", "unhealthy.example"] {
        let site = site_of(&config, HTTP, Some(hostname));
        assert!(answers_with(site, ErrorPage::NotRunning), "{site:?}");
        assert!(upstreams(site).is_empty(), "{site:?}");
    }
}
#[tokio::test]
async fn failed_load_preserves_the_last_config() {
    let directory =
        std::env::temp_dir().join(format!("ployz-caddy-load-test-{}", std::process::id()));
    let path = directory.join(CONFIG_FILE);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(&path, "last loaded").unwrap();
    let machine = Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse("a".repeat(32)).unwrap(),
        name: MachineName::parse("node-a").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.1:{MACHINE_API_PORT}").parse().unwrap(),
        )],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };
    let admin = FakeAdmin {
        fail_load: true,
        ..FakeAdmin::default()
    };

    assert!(
        reconcile(&machine, &[], &BTreeMap::new(), &path, Some(&admin),)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "last loaded");
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn reconcile_writes_routed_and_unrouted_material_and_tolerates_a_stray_directory() {
    let directory = std::env::temp_dir().join(format!(
        "ployz-caddy-cert-pinned-test-{}",
        MachineId::random()
    ));
    let path = directory.join(CONFIG_FILE);
    let certs = directory.join("certs");
    std::fs::create_dir_all(certs.join("stray")).unwrap();
    let machine = Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse("a".repeat(32)).unwrap(),
        name: MachineName::parse("node-a").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.1:{MACHINE_API_PORT}").parse().unwrap(),
        )],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };
    let observations = [observation(
        1,
        &machine.id,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
    )];
    let row = || {
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        )
    };
    let certificates = BTreeMap::from([
        (CertificateHost::parse("secure.example.com").unwrap(), row()),
        (
            CertificateHost::parse("removed.example.com").unwrap(),
            row(),
        ),
    ]);

    reconcile(
        &machine,
        &observations,
        &certificates,
        &path,
        Some(&FakeAdmin::default()),
    )
    .await
    .unwrap();

    let written_config: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let pinned_names = |host| {
        let (cert, key) = pinned(&written_config, host).unwrap();
        (file_name(&cert), file_name(&key))
    };
    let (cert_name, key_name) = pinned_names("secure.example.com");
    let (removed_cert, removed_key) = pinned_names("removed.example.com");
    let mut written: Vec<_> = std::fs::read_dir(&certs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    written.sort();
    let mut expected = vec![
        cert_name,
        key_name,
        removed_cert,
        removed_key,
        "stray".to_owned(),
    ];
    expected.sort();
    assert_eq!(written, expected);
    std::fs::remove_dir_all(directory).unwrap();
}

/// Every route change runs a pass, and a pass that rewrote each site's pair made two
/// fsyncs a file: on a slow disk, tens of seconds of a runtime worker for 100 sites.
#[tokio::test]
async fn a_pass_with_the_same_material_rewrites_no_certificate_file() {
    use std::os::unix::fs::MetadataExt as _;
    let directory = std::env::temp_dir().join(format!(
        "ployz-caddy-cert-unchanged-test-{}",
        MachineId::random()
    ));
    let path = directory.join(CONFIG_FILE);
    let certs = directory.join("certs");
    let machine_id = MachineId::parse("a".repeat(32)).unwrap();
    let machine = Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: machine_id,
        name: MachineName::parse("node-a").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.1:{MACHINE_API_PORT}").parse().unwrap(),
        )],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };
    let routed = |address| {
        [observation(
            1,
            &machine_id,
            "api",
            Some(address),
            vec![ingress("secure.example.com", 8443, HttpProtocol::Https)],
        )]
    };
    let certificates = BTreeMap::from([(
        CertificateHost::parse("secure.example.com").unwrap(),
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        ),
    )]);
    let admin = FakeAdmin::default();
    let inodes = || {
        let mut inodes: Vec<_> = std::fs::read_dir(&certs)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), entry.metadata().unwrap().ino())
            })
            .collect();
        inodes.sort();
        inodes
    };

    reconcile(
        &machine,
        &routed([10, 210, 1, 2]),
        &certificates,
        &path,
        Some(&admin),
    )
    .await
    .unwrap();
    let first = inodes();
    reconcile(
        &machine,
        &routed([10, 210, 1, 3]),
        &certificates,
        &path,
        Some(&admin),
    )
    .await
    .unwrap();

    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(inodes(), first);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn reconcile_writes_material_for_the_longest_valid_hostname() {
    let label = "b".repeat(63);
    let hostname = format!("{label}.{label}.{label}.2001-41d0-303-1da9-100--31.sslip.io");
    assert_eq!(hostname.len(), 227);
    reconcile_writes_material_for(&hostname).await;
}

async fn reconcile_writes_material_for(hostname: &str) {
    let directory = std::env::temp_dir().join(format!(
        "ployz-caddy-cert-test-{}-{}",
        std::process::id(),
        hostname.len()
    ));
    let path = directory.join(CONFIG_FILE);
    std::fs::create_dir_all(&directory).unwrap();
    let machine = Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse("a".repeat(32)).unwrap(),
        name: MachineName::parse("node-a").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.1:{MACHINE_API_PORT}").parse().unwrap(),
        )],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };
    let observations = [observation(
        1,
        &machine.id,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress(hostname, 8443, HttpProtocol::Https)],
    )];
    let material = test_material();
    let certificates = BTreeMap::from([(
        CertificateHost::parse(hostname).unwrap(),
        CertificateRow::from_parts(
            Some((material.clone(), ployz_core::ClusterRoute::Direct)),
            None,
        ),
    )]);
    let admin = FakeAdmin::default();
    let certs = directory.join("certs");
    std::fs::create_dir_all(&certs).unwrap();
    let stale_cert = certs.join("secure.example.com-old.crt");
    let stale_key = certs.join("secure.example.com-old.key");
    std::fs::write(&stale_cert, "OLD").unwrap();
    std::fs::write(&stale_key, "OLD").unwrap();

    reconcile(&machine, &observations, &certificates, &path, Some(&admin))
        .await
        .unwrap();

    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let (cert_path, key_path) = pinned(&written, hostname).expect("https pin");
    let (cert_name, key_name) = (file_name(&cert_path), file_name(&key_path));
    assert_eq!((cert_name.len(), key_name.len()), (68, 68), "{cert_name}");
    let cert = certs.join(&cert_name);
    let key = certs.join(&key_name);
    assert_eq!(
        std::fs::read_to_string(&cert).unwrap(),
        material.certificate()
    );
    assert_eq!(
        std::fs::read_to_string(&key).unwrap(),
        material.private_key()
    );
    assert_eq!(
        std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!stale_cert.exists());
    assert!(!stale_key.exists());
    let loaded = admin.loaded.lock().unwrap();
    assert_eq!(
        loaded.last().map(String::as_str),
        Some(std::fs::read_to_string(&path).unwrap().as_str()),
        "Caddy loads exactly the file it restarts from"
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn an_empty_route_answers_the_same_503_as_no_healthy_replicas() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let copy =
        |suffix: u8, name: &str, update: &dyn Fn(&mut ployz_core::ContainerObservationParts)| {
            let mut copy = observation(
                suffix,
                &local,
                name,
                Some([10, 210, 1, suffix + 1]),
                vec![ingress(&format!("{name}.example"), 80, HttpProtocol::Http)],
            );
            copy.try_update(|parts| update(parts)).unwrap();
            copy
        };
    let stopped = copy(1, "stopped", &|parts| {
        parts.runtime = ContainerRuntimeObservation::Exited { code: 137 }
    });
    let out = copy(2, "out", &|parts| parts.rotation = Some(CopyRotation::Out));
    let held = copy(3, "held", &|parts| {
        parts.rotation = Some(CopyRotation::Held(
            ployz_core::DeploymentLogId::parse("d1").unwrap(),
        ))
    });

    let config = config_for(
        &local,
        "node-a",
        &service_containers([stopped, out, held]),
        &BTreeMap::new(),
    );

    let site = |name: &str| {
        Value::from(site_of(&config, HTTP, Some(&format!("{name}.example"))).to_vec())
            .to_string()
            .replace(&format!("\"{name}\""), "\"NAME\"")
    };
    // The trace counts a copy rotated Out as gone; only what the request gets is compared.
    let route = |name: &str| {
        let routes = site_of(&config, HTTP, Some(&format!("{name}.example")));
        Value::from(
            routes
                .iter()
                .filter(|route| {
                    route["group"] != "handle" || !route.to_string().contains("ployz_trace")
                })
                .cloned()
                .collect::<Vec<_>>(),
        )
        .to_string()
        .replace(&format!("\"{name}\""), "\"NAME\"")
    };
    assert!(answers_with(
        site_of(&config, HTTP, Some("stopped.example")),
        ErrorPage::NotRunning
    ));
    assert_eq!(route("out"), route("stopped"));
    assert_eq!(site("held"), site("stopped"));
    assert!(
        site("out").contains("replicas=\\nstatus=NOT_RUNNING"),
        "{}",
        site("out")
    );
}

#[derive(Default)]
struct FakeAdmin {
    loaded: Mutex<Vec<String>>,
    fail_load: bool,
}

impl CaddyAdmin for FakeAdmin {
    async fn load(&self, config: &str) -> Result<(), Error> {
        if self.fail_load {
            return Err(Error::Admin("load failed".into()));
        }
        self.loaded.lock().unwrap().push(config.into());
        Ok(())
    }

    async fn loaded_certificates(&self) -> Result<std::collections::BTreeSet<String>, Error> {
        Ok(std::collections::BTreeSet::new())
    }
    async fn marker(&self) -> Result<Option<super::Marker>, Error> {
        Ok(self
            .loaded
            .lock()
            .unwrap()
            .last()
            .and_then(|config| super::Marker::of(config)))
    }
}

fn ingress(hostname: &str, port: u16, http_protocol: HttpProtocol) -> PortPublication {
    PortPublication::Ingress {
        hostname: IngressHost::parse(hostname).unwrap(),
        load_balancer_port: port.try_into().unwrap(),
        container_port: port.try_into().unwrap(),
        http_protocol,
        login: None,
    }
}

fn reserved(mut observation: ContainerObservation) -> ContainerObservation {
    observation
        .try_update(|parts| parts.namespace = ployz_core::Namespace::system())
        .unwrap();
    observation
}

fn observation(
    suffix: u8,
    machine_id: &MachineId,
    service_name: &str,
    address: Option<[u8; 4]>,
    ports: Vec<PortPublication>,
) -> ContainerObservation {
    let service_id = ServiceId::parse(format!("{suffix:x}").repeat(32)).unwrap();
    let service_name = ServiceName::parse(service_name).unwrap();
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": service_id,
        "name": service_name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "example.test/image", "pull_policy": "missing" },
        "ports": ports,
    }))
    .unwrap();
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: Some(CopyRotation::In),
        r#gen: None,
        container_id: ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap(),
        display_name: format!("{service_name}-{suffix}"),
        created_at_unix_nanos: 0,
        machine_id: *machine_id,
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: address.map(|address| ContainerAddress(address.into())),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}
#[test]
fn only_the_tunnel_door_may_set_the_client_address_on_the_origin_socket() {
    let config = config(&renderer_projection());
    let origin = server(&config, &tunnel_origin_listener());
    assert_eq!(origin["trusted_proxies_unix"], true);
    assert_eq!(
        origin["client_ip_headers"],
        json!(["CF-Connecting-IP", "X-Forwarded-For"])
    );
    for listen in [HTTP, HTTPS] {
        let public = server(&config, listen);
        assert!(public.get("trusted_proxies_unix").is_none(), "{public}");
    }
}

/// A tunnel's route may set any Host header, so the socket the connector reaches holds
/// only the sites of hostnames the public listeners route, and no other listener.
#[test]
fn the_origin_socket_serves_only_hostnames_the_public_listeners_route() {
    let config = config(&renderer_projection());
    let hosts = |listen: &str| {
        server(&config, listen)["routes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|route| route["match"][0]["host"][0].as_str())
            .collect::<BTreeSet<_>>()
    };
    let public = &hosts(HTTP) | &hosts(HTTPS);
    let on_socket = hosts(&tunnel_origin_listener());
    assert!(!on_socket.is_empty(), "{config}");
    assert!(on_socket.is_subset(&public), "{on_socket:?} {public:?}");
    let listeners = config["apps"]["http"]["servers"]
        .as_object()
        .unwrap()
        .values()
        .map(|server| server["listen"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        listeners,
        [
            json!([HTTPS]),
            json!([HTTP]),
            json!([tunnel_origin_listener()])
        ]
    );
}

#[test]
fn every_routed_hostname_has_a_tunnel_site_that_keeps_the_visitors_scheme() {
    let config = config(&renderer_projection());
    let origin = tunnel_origin_listener();
    let tunnel =
        |config: &Value, host: Option<&str>| site(config, &origin, host).map(<[Value]>::to_vec);

    let secure = tunnel(&config, Some("secure.example.com")).expect("a tunnel site");
    assert!(
        secure.contains(&json!({
            "match": [{"header": {"X-Forwarded-Proto": ["http"]}}],
            "handle": [{"handler": "static_response", "status_code": 308, "headers": {"Location": ["https://{http.request.host}{http.request.uri}"]}}],
        })),
        "{secure:?}"
    );
    let shared = shared(&config, &origin);
    assert!(
        shared.contains(&json!({
            "match": [{"header": {"X-Forwarded-Proto": null}}],
            "handle": [{"handler": "headers", "request": {"set": {"X-Forwarded-Proto": ["https"]}}}],
        })),
        "{shared:?}"
    );
    assert_eq!(upstreams(&secure), ["10.210.1.3:8443"]);
    assert_eq!(
        answer(&secure)["headers"]["request"]["set"]["X-Forwarded-Proto"],
        json!(["{http.request.header.X-Forwarded-Proto}"])
    );
    assert_eq!(
        server(&config, &origin)["logs"]["logger_names"]["secure.example.com"],
        json!(["ployz_requests"])
    );
    let plain = tunnel(&config, Some("example.com")).unwrap();
    assert_eq!(upstreams(&plain), ["10.210.1.2:8080", "10.210.2.2:8080"]);
    assert!(
        !handle_paths(&plain)
            .iter()
            .any(|path| path.contains("acme-challenge/Loq"))
    );
    assert!(answers_with(
        &tunnel(&config, Some("empty.example.com")).unwrap(),
        ErrorPage::NotRunning
    ));
    let unknown = tunnel(&config, None).unwrap();
    assert!(answers_with(&unknown, ErrorPage::NotDeployed));
    assert!(
        unknown
            .iter()
            .any(|route| route["match"] == json!([{"header": {"X-Forwarded-Proto": ["http"]}}]))
    );

    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("new.example.com", 8443, HttpProtocol::Https)],
    )];
    let config = config_for(
        &local,
        "node-a",
        &service_containers(observations),
        &BTreeMap::new(),
    );
    assert!(
        site(&config, HTTPS, Some("new.example.com")).is_none(),
        "{config}"
    );
    assert_eq!(
        upstreams(&tunnel(&config, Some("new.example.com")).unwrap()),
        ["10.210.1.2:8443"]
    );
}

#[test]
fn a_login_site_asks_the_gate_before_its_app_and_strips_who_signed_in() {
    use ployz_core::{IngressLogin, LoginPath, UserHeader};
    let mut projection = renderer_projection();
    let site = projection
        .sites
        .iter_mut()
        .find(|site| site.hostname.as_str() == "example.com")
        .unwrap();
    site.publication.as_mut().unwrap().login = Some(
        IngressLogin::new(
            vec![LoginPath::parse("/webhook/*").unwrap()],
            Vec::new(),
            Some(UserHeader::parse("X-WEBAUTH-USER").unwrap()),
        )
        .unwrap(),
    );
    site.publication.as_mut().unwrap().health_path = Some("/healthz".to_owned());
    let unhealthy = {
        let mut projection = projection.clone();
        for site in &mut projection.sites {
            if let Some(publication) = &mut site.publication {
                publication.health_path = None;
            }
        }
        config(&projection)
    };
    let config = config(&projection);
    let gate = json!({
        "Ployz-Login-Host": ["example.com"],
        "Ployz-Login": ["eyJvcGVuIjpbIi93ZWJob29rLyoiXSwidXNlcl9oZWFkZXIiOiJYLVdFQkFVVEgtVVNFUiJ9"],
        "Ployz-Login-Uri": ["{http.request.orig_uri}"],
        "Ployz-Request-Id": ["{http.request.uuid}"],
        "Ployz-Login-Method": ["{http.request.method}"],
        "Ployz-Login-Health": ["L2hlYWx0aHo"],
    });
    let routes = site_of(&unhealthy, HTTP, Some("example.com"));
    let check = &routes[routes.len() - 2]["handle"][0]["headers"]["request"];
    let mut without_health = gate.clone();
    without_health
        .as_object_mut()
        .unwrap()
        .remove("Ployz-Login-Health");
    assert_eq!(check["set"], without_health);
    assert_eq!(check["delete"], json!(["Ployz-Login-Health"]));
    let origin = tunnel_origin_listener();
    for listen in [HTTP, origin.as_str()] {
        let routes = site_of(&config, listen, Some("example.com"));
        let reserved = routes
            .iter()
            .find(|route| route["match"][0]["path"][0] == "/.ployz/*")
            .expect("the gate's own paths");
        assert_eq!(
            reserved["handle"][0]["routes"][0]["handle"][0],
            json!({
                "handler": "reverse_proxy",
                "upstreams": [{"dial": "unix//run/ingress/login/gate.sock"}],
                "headers": {"request": {"set": gate}},
            })
        );
        let len = routes.len();
        assert_eq!(
            routes[len - 3],
            json!({"handle": [{"handler": "headers", "request": {"delete": [
                "Ployz-User", "Ployz_User",
                "X-WEBAUTH-USER", "X-WEBAUTH_USER", "X_WEBAUTH-USER", "X_WEBAUTH_USER",
            ]}}]})
        );
        assert_eq!(
            routes[len - 2]["handle"][0],
            json!({
                "handler": "reverse_proxy",
                "upstreams": [{"dial": "unix//run/ingress/login/gate.sock"}],
                "rewrite": {"method": "GET", "uri": "/check"},
                "headers": {"request": {"set": gate}},
                "handle_response": [{
                    "match": {"status_code": [2]},
                    "routes": [
                        {"handle": [{"handler": "headers", "request": {"delete": ["Cookie", "Ployz-Uptime-Pass"]}}]},
                        {
                            "match": [{"not": [{"vars": {"{http.reverse_proxy.header.Ployz-Cookie}": [""]}}]}],
                            "handle": [{"handler": "headers", "request": {"set": {"Cookie": ["{http.reverse_proxy.header.Ployz-Cookie}"]}}}],
                        },
                        {
                            "match": [{"not": [{"vars": {"{http.reverse_proxy.header.Ployz-User}": [""]}}]}],
                            "handle": [{"handler": "headers", "request": {"set": {
                                "Ployz-User": ["{http.reverse_proxy.header.Ployz-User}"],
                                "X-WEBAUTH-USER": ["{http.reverse_proxy.header.Ployz-User}"],
                            }}}],
                        },
                    ],
                }],
            })
        );
        assert_eq!(upstreams(routes), ["10.210.1.2:8080", "10.210.2.2:8080"]);
    }
    let plain = site_of(&config, HTTPS, Some("secure.example.com"));
    assert!(
        !Value::from(plain.to_vec())
            .to_string()
            .contains("gate.sock")
    );
}

#[test]
fn a_public_hostname_of_a_service_that_names_its_users_strips_their_header() {
    use ployz_core::UserHeader;
    let mut projection = renderer_projection();
    let site = projection
        .sites
        .iter_mut()
        .find(|site| site.hostname.as_str() == "example.com")
        .unwrap();
    site.publication.as_mut().unwrap().user_headers =
        [UserHeader::parse("X-WEBAUTH-USER").unwrap()].into();
    let config = config(&projection);
    for listen in [HTTP, tunnel_origin_listener().as_str()] {
        let routes = site_of(&config, listen, Some("example.com"));
        let len = routes.len();
        assert_eq!(
            routes[len - 2],
            json!({"handle": [{"handler": "headers", "request": {"delete": [
                "Ployz-User", "Ployz_User",
                "X-WEBAUTH-USER", "X-WEBAUTH_USER", "X_WEBAUTH-USER", "X_WEBAUTH_USER",
            ]}}]})
        );
        assert_eq!(upstreams(routes), ["10.210.1.2:8080", "10.210.2.2:8080"]);
        assert!(
            !Value::from(routes.to_vec())
                .to_string()
                .contains("gate.sock")
        );
    }
}
