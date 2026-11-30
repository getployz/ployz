use super::{CONFIG_FILE, CaddyAdmin, Error, render_caddyfile};
use crate::{
    corrosion::{CertificateChallenge, CertificateRow},
    ingress::{
        ApplyError, apply_caddy,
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
    service_containers,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;

#[path = "caddy_tests/trace.rs"]
mod trace;
#[path = "caddy_tests/watcher.rs"]
mod watcher;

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

fn caddyfile_for(
    local_machine: &MachineId,
    machine_name: &str,
    containers: &[ServiceContainer],
    timestamp: &str,
    certificates: &BTreeMap<CertificateHost, CertificateRow>,
) -> String {
    render_caddyfile(
        &projection(local_machine, machine_name, containers, certificates),
        timestamp,
    )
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
    apply_caddy(&projection, config_file, admin)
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
    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &BTreeMap::new(),
    );
    assert!(caddyfile.contains("auto_https off"));
    assert!(caddyfile.contains("error NOT_DEPLOYED 404"));
    assert!(caddyfile.contains("lb_retries 3"));
    assert!(caddyfile.contains("fail_duration 30s"));
    assert!(caddyfile.contains("max_fails 2"));
    assert!(caddyfile.contains("log_append upstream {http.reverse_proxy.upstream.hostport}"));
    // An unknown hostname a pinned wildcard covers gets 404 over HTTPS too, not an empty 200.
    assert_eq!(
        automatic_site_block(&caddyfile, "https://"),
        format!(
            "import ployz_headers {local} import ployz_client_ip \
             import ployz_trace {local} \"\" \"\" NOT_DEPLOYED \
             error NOT_DEPLOYED 404 import error_page {local} import ployz_log"
        )
    );
    let health = automatic_site_block(&caddyfile, "http://");
    let handler = automatic_site_block(&health, INGRESS_VERIFY_PATH);
    assert!(handler.contains(&format!("respond \"{local}\" 200")));
    let site = automatic_site_block(&caddyfile, "http://example.com");
    assert!(site.contains("reverse_proxy 10.210.1.2:80 10.210.2.2:80 { import common_proxy }"));
    // Both the catch-all and a hostname's own site answer the hostname verify probe, ahead of the app.
    for block in [&health, &site] {
        let verify = automatic_site_block(block, HOSTNAME_VERIFY_PATH);
        assert!(verify.contains(&format!("respond \"{local}\" 200")));
    }
}

#[test]
fn every_reverse_proxy_balances_by_load_dials_briefly_and_bounds_the_wait_for_headers() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");

    let common = automatic_site_block(&caddyfile, "(common_proxy)");
    assert!(common.contains("lb_policy least_conn"), "{common}");
    assert!(
        common.contains("transport http { dial_timeout 500ms response_header_timeout 60s }"),
        "{common}"
    );
    let proxies = caddyfile
        .lines()
        .zip(caddyfile.lines().skip(1))
        .filter(|(line, _)| line.trim_start().starts_with("reverse_proxy "))
        .collect::<Vec<_>>();
    assert!(proxies.len() >= 2, "{caddyfile}");
    for (proxy, body) in proxies {
        assert!(
            ["import common_proxy", "import tunnel_proxy"].contains(&body.trim()),
            "{proxy}: {body}"
        );
    }
    let tunnel = automatic_site_block(&caddyfile, "(tunnel_proxy)");
    assert!(tunnel.starts_with("import common_proxy "), "{tunnel}");
}

#[test]
fn every_site_answers_failures_with_the_error_page() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");

    let snippet = automatic_site_block(&caddyfile, "(error_page)");
    for code in [
        "NOT_RUNNING",
        "NOT_DEPLOYED",
        "NO_RESPONSE",
        "INTERNAL_ERROR",
    ] {
        assert!(snippet.contains(code), "{code}");
    }
    // An HTTP/2 authority isn't validated like an HTTP/1 Host, so the page only shows a safe copy.
    assert_eq!(
        snippet.matches("{http.request.host}").count(),
        1,
        "only the sanitizing map reads the raw host"
    );
    assert!(snippet.contains(r#"map {http.request.host} {ployz_host} { ~^([a-zA-Z0-9.:-]+)$ "${1}" default "this domain" }"#));
    assert!(
        snippet.find("handle @json").unwrap() < snippet.find("handle @html").unwrap(),
        "a client that accepts JSON at all gets JSON"
    );
    let error_page = format!("import error_page {}", "a".repeat(32));
    for (address, tail) in [
        ("http://", " import ployz_log"),
        ("https://", " import ployz_log"),
        ("http://empty.example.com", ""),
        ("http://example.com", ""),
        ("https://secure.example.com", ""),
    ] {
        let site = automatic_site_block(&caddyfile, address);
        assert!(
            site.ends_with(&format!("{error_page}{tail}")),
            "{address}: {site}"
        );
    }
}

#[test]
fn only_cloudflare_peers_may_set_the_client_address() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");

    let global = caddyfile
        .split_once("\n{\n")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .expect("global options block")
        .0;
    let mut expected = ployz_core::CLOUDFLARE_RANGES.to_vec();
    expected.sort_unstable();
    for address in [":80", ":443"] {
        let block = automatic_site_block(global, address);
        let trusted = block
            .split_once("trusted_proxies static ")
            .and_then(|(_, rest)| rest.split_once(" client_ip_headers CF-Connecting-IP"))
            .expect("trusted_proxies line")
            .0;
        let mut ranges = trusted.split(' ').collect::<Vec<_>>();
        ranges.sort_unstable();
        assert_eq!(
            ranges, expected,
            "every Cloudflare range, each once, on {address}"
        );
    }
    assert_eq!(caddyfile.matches("servers ").count(), 3);

    let proxy = automatic_site_block(&caddyfile, "(common_proxy)");
    assert!(
        proxy.contains(
            "header_up X-Forwarded-For {client_ip} header_up X-Real-IP {client_ip} \
             header_up X-Forwarded-Host {hostport} header_up X-Forwarded-Proto {scheme}"
        ),
        "forwarded headers from a trusted peer never reach the app: {proxy}"
    );
    assert!(
        !proxy.contains("CF-Connecting-IP"),
        "an app behind Ployz may forward its headers to a site behind Cloudflare: {proxy}"
    );
}

#[test]
fn only_the_request_file_names_the_visitor() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");
    let deletes = |block: &str, fields: &[&str]| {
        for field in fields {
            assert!(
                block.contains(&format!("{field} delete")),
                "{field}: {block}"
            );
        }
    };

    let global = caddyfile
        .split_once("\n{\n")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .expect("global options block")
        .0;
    deletes(global, &super::VISITOR_FIELDS);
    deletes(global, &super::CONNECTION_FIELDS);
    assert!(
        global.contains("\t\texclude http.stdlib events\n"),
        "handshake errors and TLS events name the client where no filter reaches: {global}"
    );
    deletes(
        &automatic_site_block(&caddyfile, "(ployz_log)"),
        &super::VISITOR_FIELDS,
    );
    assert_eq!(
        automatic_site_block(&caddyfile, "(ployz_requests)"),
        "log_append namespace {args[0]} log_append service {args[1]} log ployz_requests { \
         output file /run/ingress/requests/access.log { roll_size 10MiB roll_keep 1 \
         roll_uncompressed mode 0600 } }"
    );
    assert_eq!(
        caddyfile.matches("\tlog\n").count(),
        0,
        "every site log is filtered"
    );

    for (address, published) in [
        ("http://example.com", true),
        ("http://empty.example.com", true),
        ("https://secure.example.com", true),
        ("http://", false),
        ("https://", false),
    ] {
        let site = automatic_site_block(&caddyfile, address);
        assert_eq!(
            site.contains("import ployz_requests app "),
            published,
            "{address}: {site}"
        );
        assert_eq!(
            site.contains("import ployz_log"),
            !published,
            "a request lands in exactly one log: {address}: {site}"
        );
    }
}

#[test]
fn shared_renderer_projection_drives_caddy() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");

    assert!(caddyfile.contains("http://empty.example.com"));
    assert!(caddyfile.contains("error NOT_RUNNING 503"));
    assert!(
        caddyfile.contains("reverse_proxy 10.210.1.2:8080 10.210.2.2:8080"),
        "{caddyfile}"
    );
    let pin = pinned_tls_line(&caddyfile, "secure.example.com").expect("https pin");
    assert!(pin.contains(".crt") && pin.contains(".key"), "{pin}");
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(vec![blog, shop_rollout, shop_old]),
        "TIMESTAMP",
        &BTreeMap::new(),
    );

    assert!(
        caddyfile.contains("reverse_proxy 10.210.1.2:80 10.210.1.3:80"),
        "{caddyfile}"
    );
    assert!(
        !caddyfile.contains("10.210.2.2"),
        "loser must not join the winner's upstream pool: {caddyfile}"
    );
    assert_eq!(
        caddyfile.matches("http://api.example.com {").count(),
        1,
        "{caddyfile}"
    );
    assert_eq!(
        caddyfile.matches("http://api.example.com:8480 {").count(),
        1,
        "{caddyfile}"
    );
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
        caddyfile_for(
            &local,
            "node-a",
            &service_containers(observations),
            "TIMESTAMP",
            &BTreeMap::new(),
        )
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    let pin = pinned_tls_line(&caddyfile, "secure.example.com").expect("https pin");
    assert!(
        pin.contains("tls /config/caddy/certs/") && pin.contains(".crt") && pin.contains(".key"),
        "{pin}"
    );
    let https = automatic_site_block(&caddyfile, "https://secure.example.com");
    assert!(https.contains(&pin.split_whitespace().collect::<Vec<_>>().join(" ")));
    assert!(https.contains("reverse_proxy 10.210.1.2:8443"));
    let http = automatic_site_block(&caddyfile, "http://example.com");
    assert!(http.contains("reverse_proxy 10.210.1.2:80"));
    assert!(!http.contains("tls "));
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

    let caddyfile = render_caddyfile(&projection, "TIMESTAMP");
    assert!(
        pinned_tls_line(&caddyfile, "api.apps.example.com").is_some(),
        "{caddyfile}"
    );
    assert!(!caddyfile.contains("*.apps.example.com"), "{caddyfile}");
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
    let first = caddyfile_for(
        &local,
        "node-a",
        &containers,
        "TIMESTAMP",
        &BTreeMap::from([(
            CertificateHost::parse("secure.example.com").unwrap(),
            CertificateRow::from_parts(
                Some((test_material(), ployz_core::ClusterRoute::Direct)),
                None,
            ),
        )]),
    );
    let second = caddyfile_for(
        &local,
        "node-a",
        &containers,
        "TIMESTAMP",
        &BTreeMap::from([(
            CertificateHost::parse("secure.example.com").unwrap(),
            CertificateRow::from_parts(
                Some((test_material(), ployz_core::ClusterRoute::Direct)),
                None,
            ),
        )]),
    );

    assert_ne!(
        pinned_tls_line(&first, "secure.example.com"),
        pinned_tls_line(&second, "secure.example.com")
    );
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
    let without = caddyfile_for(&local, "node-a", &containers, "TIMESTAMP", &BTreeMap::new());
    let unrelated = BTreeMap::from([(
        CertificateHost::parse("other.example.com").unwrap(),
        CertificateRow::from_parts(
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        ),
    )]);
    let with_unrelated = caddyfile_for(&local, "node-a", &containers, "TIMESTAMP", &unrelated);

    assert!(!without.contains("tls "));
    assert!(!without.contains("https://secure.example.com"));
    assert!(without.contains("auto_https off"));
    // Another hostname's material adds its own site and nothing for this one.
    assert!(!with_unrelated.contains("https://secure.example.com"));
    assert!(pinned_tls_line(&with_unrelated, "other.example.com").is_some());
    assert_eq!(
        with_unrelated.matches("\ttls ").count(),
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
    let before = caddyfile_for(
        &local,
        "node-a",
        &service_containers(routed),
        "TIMESTAMP",
        &certificates,
    );
    let after = caddyfile_for(&local, "node-a", &[], "TIMESTAMP", &certificates);

    let pin = pinned_tls_line(&after, "secure.example.com").expect("the material stays pinned");
    assert_eq!(pinned_tls_line(&before, "secure.example.com"), Some(pin));
    let https = automatic_site_block(&after, "https://secure.example.com");
    assert!(https.contains("error NOT_DEPLOYED 404"), "{https}");
    assert!(!https.contains("reverse_proxy"), "{https}");
    assert!(!after.contains("http://secure.example.com"), "{after}");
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

    let caddyfile = render_caddyfile(&projection, "TIMESTAMP");
    let stem = crate::ingress::certificates::certificate_file_stem(&web.hostname, &wildcard);
    let pin = pinned_tls_line(&caddyfile, "web.apps.example.com").expect("web.apps is pinned");
    assert!(pin.contains(&stem), "{pin}");
    let https = automatic_site_block(&caddyfile, "https://web.apps.example.com");
    assert!(https.contains("error NOT_DEPLOYED 404"), "{https}");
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    assert!(
        !caddyfile.contains("https://plain.example.com"),
        "{caddyfile}"
    );
    assert!(!caddyfile.contains("\ttls "), "{caddyfile}");
    let http = automatic_site_block(&caddyfile, "http://plain.example.com");
    assert!(http.contains("reverse_proxy 10.210.1.2:80"), "{http}");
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

    let caddyfile = caddyfile_for(&local, "node-a", &[], "TIMESTAMP", &certificates);

    let http = automatic_site_block(&caddyfile, "http://secure.example.com");
    assert!(
        http.contains("/.well-known/acme-challenge/LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0"),
        "{http}"
    );
    assert!(http.contains("error NOT_DEPLOYED 404"), "{http}");
    assert!(pinned_tls_line(&caddyfile, "secure.example.com").is_some());
    let https = automatic_site_block(&caddyfile, "https://secure.example.com");
    assert!(https.contains("error NOT_DEPLOYED 404"), "{https}");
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    assert!(caddyfile.contains("auto_https off"));
    let site = automatic_site_block(&caddyfile, "http://secure.example.com");
    let challenge = automatic_site_block(
        &site,
        "/.well-known/acme-challenge/LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
    );
    assert!(challenge.contains("respond \"LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\" 200"));
    assert!(site.contains("error NOT_DEPLOYED 404"), "{site}");
    assert!(!site.contains("NOT_RUNNING"), "{site}");
    assert!(!caddyfile.contains("https://secure.example.com"));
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    let http = automatic_site_block(&caddyfile, "http://secure.example.com");
    // Caddy orders a bare `redir` before every handle; inside a matcherless handle it runs last.
    assert!(
        http.contains(
            r#"handle { header cache-control "max-age=300" redir https://{host}{uri} 308 }"#
        ),
        "{http}"
    );
    assert!(!http.contains("reverse_proxy"), "{http}");
    assert!(
        http.contains("/.well-known/acme-challenge/LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0")
    );
    assert!(http.contains(HOSTNAME_VERIFY_PATH), "{http}");
    let https = automatic_site_block(&caddyfile, "https://secure.example.com");
    assert!(https.contains("reverse_proxy 10.210.1.2:8443"));
    assert!(!https.contains("redir"));

    let both = automatic_site_block(&caddyfile, "http://both.example.com");
    assert!(both.contains("reverse_proxy 10.210.1.2:80"), "{both}");
    assert!(!both.contains("redir"), "{both}");
}

#[test]
fn last_error_is_a_skipped_certificate_comment() {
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    for diagnostic in [
        "Certificates not served",
        "secure.example.com resolves to 198.51.100.10",
    ] {
        assert!(caddyfile.contains(diagnostic));
        assert!(
            caddyfile
                .lines()
                .filter(|line| line.contains(diagnostic))
                .all(|line| line.trim_start().starts_with('#'))
        );
    }
    assert!(!caddyfile.contains("https://secure.example.com"));
}

#[test]
fn last_error_is_omitted_once_material_exists() {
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
            Some((test_material(), ployz_core::ClusterRoute::Direct)),
            None,
        )
        .with_error("stale"),
    )]);

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    assert!(!caddyfile.contains("Certificates not served"));
    assert!(!caddyfile.contains("stale"));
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &BTreeMap::new(),
    );
    assert!(caddyfile.contains("reverse_proxy 10.210.1.2:80"));
    assert!(!caddyfile.contains("10.210.1.4"));
    assert!(!caddyfile.contains("hook.example"));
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &BTreeMap::new(),
    );
    assert!(caddyfile.contains(INGRESS_VERIFY_PATH));
    assert!(caddyfile.contains("http://missing.example"));
    assert!(caddyfile.contains("error NOT_RUNNING 503"));
    assert!(caddyfile.contains("http://web.opaque.ployz.example"));
    assert!(caddyfile.contains("reverse_proxy 10.210.1.9:8080"));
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers([healthy, stopped, unhealthy]),
        "TIMESTAMP",
        &BTreeMap::new(),
    );

    let healthy = automatic_site_block(&caddyfile, "http://healthy.example");
    assert!(healthy.contains("reverse_proxy 10.210.1.2:80"));
    assert!(!healthy.contains("NOT_RUNNING"));
    for hostname in ["stopped.example", "unhealthy.example"] {
        let site = automatic_site_block(&caddyfile, &format!("http://{hostname}"));
        assert!(site.contains("error NOT_RUNNING 503"), "{site}");
        assert!(!site.contains("reverse_proxy"), "{site}");
    }
    assert!(!caddyfile.contains("unknown Host"));
}

#[tokio::test]
async fn failed_load_preserves_the_last_caddyfile() {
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

#[test]
fn certificate_error_text_cannot_add_caddyfile_lines() {
    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    )];
    let certificates = BTreeMap::from([(
        CertificateHost::parse("example.com").unwrap(),
        CertificateRow::decode(
            r#"{"last_error":"refused\r\n}\nhttp://evil.example {\n\trespond pwned"}"#,
        )
        .unwrap(),
    )]);

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &certificates,
    );

    let injected: Vec<_> = caddyfile
        .lines()
        .filter(|line| line.contains("evil.example") || line.contains("pwned"))
        .collect();
    assert!(
        matches!(injected.as_slice(), [line] if line.starts_with("# - example.com: refused")),
        "{caddyfile}"
    );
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

    let caddyfile = std::fs::read_to_string(&path).unwrap();
    let (cert_name, key_name) =
        pinned_file_names(pinned_tls_line(&caddyfile, "secure.example.com").unwrap());
    let (removed_cert, removed_key) =
        pinned_file_names(pinned_tls_line(&caddyfile, "removed.example.com").unwrap());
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
async fn reconcile_writes_material_and_pins_it_before_load() {
    reconcile_writes_material_for("secure.example.com").await;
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

    let caddyfile = std::fs::read_to_string(&path).unwrap();
    let pin = pinned_tls_line(&caddyfile, hostname).expect("https pin");
    let (cert_name, key_name) = pinned_file_names(pin);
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
    let adapted = admin.adapted.lock().unwrap();
    assert!(
        adapted
            .last()
            .is_some_and(|config| config.contains(&format!("tls /config/caddy/certs/{cert_name}")))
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

    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers([stopped, out, held]),
        "TIMESTAMP",
        &BTreeMap::new(),
    );

    let site = |name: &str| {
        automatic_site_block(&caddyfile, &format!("http://{name}.example")).replace(name, "NAME")
    };
    // The trace counts a copy rotated Out as gone; only what the request gets is compared.
    let route = |name: &str| {
        let block = site(name);
        let (head, rest) = block.split_once("import ployz_trace").unwrap();
        let (_, tail) = rest.split_once("import ployz_requests").unwrap();
        format!("{head}{tail}")
    };
    assert!(site("stopped").contains("error NOT_RUNNING 503"));
    assert_eq!(route("out"), route("stopped"));
    assert_eq!(site("held"), site("stopped"));
    assert!(site("out").contains(" \"\" \"\" NOT_RUNNING"));
}

// Only for automatic sites: their tokens contain no quoted braces or placeholders.
// ponytail: use Caddy adaptation if these fixtures grow arbitrary user directives.
fn automatic_site_block(caddyfile: &str, address: &str) -> String {
    let content = caddyfile
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join(" ");
    let mut tokens = content
        .split_whitespace()
        .skip_while(|token| *token != address);
    assert_eq!(tokens.next(), Some(address), "missing site {address}");
    assert_eq!(tokens.next(), Some("{"));
    let mut depth = 1;
    let mut body = Vec::new();
    for token in tokens {
        match token {
            "{" => depth += 1,
            "}" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return body.join(" ");
        }
        body.push(token);
    }
    panic!("unclosed site {address}");
}

fn pinned_tls_line<'a>(caddyfile: &'a str, hostname: &str) -> Option<&'a str> {
    let header = format!("https://{hostname} {{");
    caddyfile
        .lines()
        .skip_while(|line| *line != header)
        .take_while(|line| *line != "}")
        .find(|line| line.starts_with("\ttls /config/caddy/certs/"))
}

fn pinned_file_names(pin: &str) -> (String, String) {
    let mut paths = pin.split_whitespace().skip(1);
    let cert = paths.next().expect("cert path");
    let key = paths.next().expect("key path");
    (
        Path::new(cert)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
        Path::new(key)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
    )
}

#[derive(Default)]
struct FakeAdmin {
    adapted: Mutex<Vec<String>>,
    fail_load: bool,
}

impl CaddyAdmin for FakeAdmin {
    async fn adapt(&self, caddyfile: &str) -> Result<String, Error> {
        self.adapted.lock().unwrap().push(caddyfile.into());
        Ok("{}".into())
    }

    async fn load(&self, _json: &str) -> Result<(), Error> {
        if self.fail_load {
            Err(Error::Admin("load failed".into()))
        } else {
            Ok(())
        }
    }

    async fn loaded_certificates(&self) -> Result<std::collections::BTreeSet<String>, Error> {
        Ok(std::collections::BTreeSet::new())
    }
}

fn ingress(hostname: &str, port: u16, http_protocol: HttpProtocol) -> PortPublication {
    PortPublication::Ingress {
        hostname: IngressHost::parse(hostname).unwrap(),
        load_balancer_port: port.try_into().unwrap(),
        container_port: port.try_into().unwrap(),
        http_protocol,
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
    })
    .unwrap()
}

#[test]
fn only_the_tunnel_door_may_set_the_client_address_on_the_origin_socket() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");
    let global = caddyfile
        .split_once("\n{\n")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .expect("global options block")
        .0;
    let origin = automatic_site_block(global, "unix//run/ingress/tunnel/origin.sock|0222");
    assert_eq!(
        origin,
        "trusted_proxies_unix client_ip_headers CF-Connecting-IP X-Forwarded-For"
    );
    assert!(
        !global.contains("servers :8480"),
        "a bare port matches no server bound to a socket: {global}"
    );
}

/// A tunnel's route may set any Host header, so the socket the connector reaches holds
/// only the sites of hostnames the public listeners route, and no other listener.
#[test]
fn the_origin_socket_serves_only_hostnames_the_public_listeners_route() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");
    let sites = caddyfile
        .lines()
        .filter(|line| !line.starts_with(['\t', '#', '(', ' ']) && line.ends_with(" {"))
        .map(|line| line.trim_end_matches(" {"))
        .collect::<Vec<_>>();
    let public = sites
        .iter()
        .filter_map(|site| {
            site.strip_prefix("http://")
                .or_else(|| site.strip_prefix("https://"))
        })
        .filter(|host| !host.is_empty() && !host.contains(':'))
        .collect::<BTreeSet<_>>();
    let on_socket = sites
        .iter()
        .filter_map(|site| site.strip_prefix("http://")?.strip_suffix(":8480"))
        .filter(|host| !host.is_empty())
        .collect::<BTreeSet<_>>();
    assert!(!on_socket.is_empty(), "{caddyfile}");
    assert!(on_socket.is_subset(&public), "{on_socket:?} {public:?}");
    for site in sites.iter().filter(|site| site.ends_with(":8480")) {
        assert!(
            automatic_site_block(&caddyfile, site).starts_with("import tunnel_site "),
            "{site} is not bound to the origin socket"
        );
    }
    assert!(!caddyfile.contains("bind 127.0.0.1"), "{caddyfile}");
}

#[test]
fn every_routed_hostname_has_a_tunnel_site_that_keeps_the_visitors_scheme() {
    let caddyfile = render_caddyfile(&renderer_projection(), "TIMESTAMP");

    let site = automatic_site_block(&caddyfile, "(tunnel_site)");
    assert!(
        site.starts_with("bind unix//run/ingress/tunnel/origin.sock|0222 "),
        "{site}"
    );
    assert!(
        site.contains("@plain header X-Forwarded-Proto http redir @plain https://{host}{uri} 308"),
        "{site}"
    );
    assert!(
        site.contains(
            "@noproto header !X-Forwarded-Proto request_header @noproto X-Forwarded-Proto https"
        ),
        "{site}"
    );
    let proxy = automatic_site_block(&caddyfile, "(tunnel_proxy)");
    assert_eq!(
        proxy,
        "import common_proxy header_up X-Forwarded-Proto {header.X-Forwarded-Proto}"
    );

    let secure = automatic_site_block(&caddyfile, "http://secure.example.com:8480");
    assert!(
        secure.contains("import tunnel_site aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        "{secure}"
    );
    assert!(
        secure.contains("reverse_proxy 10.210.1.3:8443 { import tunnel_proxy }"),
        "{secure}"
    );
    assert!(secure.contains("import ployz_requests app api"), "{secure}");
    assert!(
        !secure.contains("tls "),
        "the door terminates TLS: {secure}"
    );
    let plain = automatic_site_block(&caddyfile, "http://example.com:8480");
    assert!(
        plain.contains("reverse_proxy 10.210.1.2:8080 10.210.2.2:8080 { import tunnel_proxy }"),
        "{plain}"
    );
    assert!(!plain.contains("acme-challenge/Loq"), "{plain}");
    let empty = automatic_site_block(&caddyfile, "http://empty.example.com:8480");
    assert!(empty.contains("error NOT_RUNNING 503"), "{empty}");
    let unknown = automatic_site_block(&caddyfile, "http://:8480");
    assert!(unknown.contains("error NOT_DEPLOYED 404"), "{unknown}");
    assert!(unknown.contains("import tunnel_site"), "{unknown}");

    let local = MachineId::parse("a".repeat(32)).unwrap();
    let observations = vec![observation(
        1,
        &local,
        "api",
        Some([10, 210, 1, 2]),
        vec![ingress("new.example.com", 8443, HttpProtocol::Https)],
    )];
    let caddyfile = caddyfile_for(
        &local,
        "node-a",
        &service_containers(observations),
        "TIMESTAMP",
        &BTreeMap::new(),
    );
    assert!(
        !caddyfile.contains("\nhttps://new.example.com {"),
        "{caddyfile}"
    );
    let tunnel = automatic_site_block(&caddyfile, "http://new.example.com:8480");
    assert!(
        tunnel.contains("reverse_proxy 10.210.1.2:8443 { import tunnel_proxy }"),
        "{tunnel}"
    );
}
