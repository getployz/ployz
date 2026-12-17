//! What the Publisher claims Caddy serves, against an admin that answers as Caddy's does.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use ployz_core::{
    ContainerId, ContainerObservation, CopyRotation, HttpProtocol, Machine, Namespace,
    PortPublication, QualifiedService, ServiceName, service_containers,
};
use ployz_decide::caddy_load::{ProxyProof, RouteEvidence};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::reachable::{copy, local, machine};
use crate::{
    ingress::{Https, PublishedRoutes, Publisher, caddy},
    test_dir::TestDir,
};
use ployz_core::reach::Reach;

/// The parts of Caddy's admin the Publisher talks to: the config under an ETag, read back at
/// any path, and the leaf each SNI name's TLS policy selects.
#[derive(Default)]
struct Admin {
    config: String,
    etag: u64,
    refuse: bool,
    /// Answer a load and keep the config it had, as a Caddy restarted mid-load does.
    lose: bool,
    /// Keep serving the leaves of the previous load, as a stale certificate cache would.
    stale_leaves: bool,
    /// The keys Caddy could load, by the path its config names the certificate at.
    keys: BTreeMap<String, Arc<rustls::sign::CertifiedKey>>,
    /// The certificate path each SNI name is served from.
    served: BTreeMap<String, String>,
}

impl Admin {
    fn loaded(&mut self) {
        if self.stale_leaves {
            return;
        }
        let config: Value = serde_json::from_str(&self.config).unwrap_or_default();
        let files = config.pointer("/apps/tls/certificates/load_files");
        let file = |tag: &Value| {
            files?
                .as_array()?
                .iter()
                .find(|file| file.pointer("/tags/0") == Some(tag))?
                .get("certificate")?
                .as_str()
                .map(str::to_owned)
        };
        let policies = config.pointer("/apps/http/servers/srv0/tls_connection_policies");
        self.served = policies
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|policy| {
                let name = policy.pointer("/match/sni/0")?.as_str()?.to_owned();
                Some((
                    name,
                    file(policy.pointer("/certificate_selection/any_tag/0")?)?,
                ))
            })
            .collect();
    }
}

async fn admin(
    state: axum::extract::State<Arc<Mutex<Admin>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut admin = state.lock().unwrap();
    match (method, uri.path()) {
        (Method::GET, "/config/") => (
            [(header::ETAG, format!("\"{}\"", admin.etag))],
            admin.config.clone(),
        )
            .into_response(),
        (Method::POST, "/config/") => {
            let current = format!("\"{}\"", admin.etag);
            if headers.get(header::IF_MATCH).and_then(|v| v.to_str().ok()) != Some(&current) {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
            if admin.refuse {
                return (StatusCode::BAD_REQUEST, "loading config: refused").into_response();
            }
            if !admin.lose {
                admin.config = String::from_utf8(body.to_vec()).unwrap();
                admin.loaded();
            }
            admin.etag += 1;
            StatusCode::OK.into_response()
        }
        // Caddy answers 400 for a path its config lacks.
        (Method::GET, path) if path.starts_with("/config/") => {
            let config: Value = serde_json::from_str(&admin.config).unwrap_or_default();
            match config.pointer(&path["/config".len()..]) {
                Some(value) => value.to_string().into_response(),
                None => StatusCode::BAD_REQUEST.into_response(),
            }
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

fn marker(config: &str) -> Option<String> {
    let config: Value = serde_json::from_str(config).ok()?;
    Some(config.pointer("/apps/http/@id")?.as_str()?.to_owned())
}

struct Harness {
    dir: TestDir,
    publisher: Publisher,
    admin: Arc<Mutex<Admin>>,
    serving: Option<CancellationToken>,
    https: Https,
}

impl Harness {
    fn new() -> Self {
        let dir = TestDir::new("ingress-publisher");
        let publisher = Publisher::new(&dir.0.join("data"), &dir.0.join("run"), None).unwrap();
        Self {
            dir,
            publisher,
            admin: Arc::default(),
            serving: None,
            https: Https::default(),
        }
    }

    fn config_file(&self) -> PathBuf {
        self.dir.0.join("data").join(caddy::CONFIG_FILE)
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.config_file()).unwrap()
    }

    /// A Caddy whose admin answers on the socket, as one starting from `config` would.
    fn start_caddy(&mut self, config: &str) {
        self.stop_caddy();
        {
            let mut admin = self.admin.lock().unwrap();
            admin.config = config.to_owned();
            admin.etag = 0;
            admin.refuse = false;
            admin.lose = false;
            admin.loaded();
        }
        let socket = self.dir.0.join("run").join(caddy::ADMIN_SOCKET);
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let router = axum::Router::new()
            .fallback(admin)
            .with_state(Arc::clone(&self.admin));
        let stop = CancellationToken::new();
        tokio::spawn(
            axum::serve(listener, router)
                .with_graceful_shutdown(stop.clone().cancelled_owned())
                .into_future(),
        );
        self.serving = Some(stop);
    }

    fn stop_caddy(&mut self) {
        if let Some(stop) = self.serving.take() {
            stop.cancel();
            let _ = std::fs::remove_file(self.dir.0.join("run").join(caddy::ADMIN_SOCKET));
        }
    }

    fn live_marker(&self) -> Option<String> {
        marker(&self.admin.lock().unwrap().config)
    }

    async fn apply(
        &mut self,
        local: &Machine,
        copies: Vec<ContainerObservation>,
        caddies: &[ContainerObservation],
    ) -> std::io::Result<PublishedRoutes> {
        let containers = service_containers(copies);
        let pass = Reach::new(local.id).pass(&containers, &BTreeSet::new(), &BTreeSet::new());
        self.publisher
            .apply(local, &pass, &BTreeMap::new(), caddies, &self.https)
            .await
    }
}

fn caddy_container(suffix: u8) -> ContainerObservation {
    let mut caddy = copy(suffix, machine('a'), CopyRotation::In);
    caddy
        .try_update(|parts| {
            parts.namespace = Namespace::system();
            parts.resolved_spec.name = ServiceName::parse("ingress").unwrap();
            parts.resolved_spec.ports.clear();
        })
        .unwrap();
    assert!(caddy.is_system_ingress());
    caddy
}

fn api() -> QualifiedService {
    QualifiedService::parse("app/api").unwrap()
}

fn id(suffix: u8) -> ContainerId {
    ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap()
}

fn settled(copies: &[u8]) -> RouteEvidence<QualifiedService, ContainerId> {
    RouteEvidence::settled(&BTreeMap::from([(
        api(),
        copies.iter().copied().map(id).collect(),
    )]))
}

fn dialed(routes: &PublishedRoutes) -> Option<BTreeSet<ContainerId>> {
    let addresses = routes.addresses.as_ref()?;
    Some(
        addresses
            .get(&api())
            .map(|copies| copies.keys().copied().collect())
            .unwrap_or_default(),
    )
}

fn https_only(mut copy: ContainerObservation) -> ContainerObservation {
    copy.try_update(|parts| {
        for port in &mut parts.resolved_spec.ports {
            if let PortPublication::Ingress { http_protocol, .. } = port {
                *http_protocol = HttpProtocol::Https;
            }
        }
    })
    .unwrap();
    copy
}

#[tokio::test]
async fn only_a_load_the_one_running_caddy_reports_acks_its_routes() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    let caddy = [caddy_container(0xc)];

    let routes = harness
        .apply(
            &local(),
            vec![copy(1, machine('a'), CopyRotation::In)],
            &caddy,
        )
        .await
        .unwrap();

    assert_eq!(routes.evidence, settled(&[1]));
    assert_eq!(dialed(&routes), Some(BTreeSet::from([id(1)])));
    // A restart reads the same load.
    assert_eq!(marker(&harness.file()), harness.live_marker());
    assert_eq!(
        harness.publisher.recheck(&machine('a'), &caddy).await,
        ProxyProof::Serving
    );
}

#[tokio::test]
async fn a_file_written_while_no_caddy_runs_acks_nothing() {
    let mut harness = Harness::new();

    let routes = harness
        .apply(&local(), vec![copy(1, machine('a'), CopyRotation::In)], &[])
        .await
        .unwrap();

    assert!(
        marker(&harness.file()).is_some(),
        "a starting Caddy reads it"
    );
    assert_eq!(routes.evidence, RouteEvidence::Unknown);
    assert_eq!(routes.addresses, None);
    assert_eq!(routes.with_door, None);
}

#[tokio::test]
async fn a_silent_or_unpinned_admin_never_acks() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    let copies = || vec![copy(1, machine('a'), CopyRotation::In)];

    // An admin answers, but Docker reports no running Caddy to pin it to.
    let unpinned = harness.apply(&local(), copies(), &[]).await.unwrap();
    // Two Caddies share the admin socket, so the answer names neither.
    let two = [caddy_container(0xc), caddy_container(0xd)];
    let ambiguous = harness.apply(&local(), copies(), &two).await;
    harness.stop_caddy();
    let silent = harness
        .apply(&local(), copies(), &[caddy_container(0xc)])
        .await;

    assert!(ambiguous.is_err() && silent.is_err());
    assert_eq!(harness.live_marker(), None, "nothing was loaded");
    for routes in [unpinned, harness.publisher.subscribe().borrow().clone()] {
        assert_eq!(routes.evidence, RouteEvidence::Unknown);
        assert_eq!(routes.addresses, None);
        assert_eq!(routes.certificate_files, None);
    }
}

#[tokio::test]
async fn a_refused_load_keeps_the_last_safe_file_and_never_acks_the_new_route() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    let caddy = [caddy_container(0xc)];
    harness
        .apply(
            &local(),
            vec![copy(1, machine('a'), CopyRotation::In)],
            &caddy,
        )
        .await
        .unwrap();
    let safe = harness.file();
    harness.admin.lock().unwrap().refuse = true;

    let refused = harness
        .apply(
            &local(),
            vec![
                copy(1, machine('a'), CopyRotation::In),
                copy(2, machine('a'), CopyRotation::In),
            ],
            &caddy,
        )
        .await;

    assert!(refused.is_err());
    assert_eq!(harness.file(), safe);
    let routes = harness.publisher.subscribe().borrow().clone();
    // Caddy still serves copy 1; copy 2 may only be possibly routed.
    assert_eq!(dialed(&routes), Some(BTreeSet::from([id(1)])));
    assert_ne!(routes.evidence, settled(&[1, 2]));
    assert_ne!(routes.evidence, settled(&[1]));
}

#[tokio::test]
async fn a_load_caddy_does_not_report_back_never_acks() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    harness.admin.lock().unwrap().lose = true;

    let lost = harness
        .apply(
            &local(),
            vec![copy(1, machine('a'), CopyRotation::In)],
            &[caddy_container(0xc)],
        )
        .await;

    assert!(lost.is_err());
    let routes = harness.publisher.subscribe().borrow().clone();
    assert_ne!(routes.evidence, settled(&[1]));
    assert_eq!(routes.addresses, None);
}

#[tokio::test]
async fn a_changed_caddy_or_a_foreign_load_drops_the_ack_until_loaded_again() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    let first = [caddy_container(0xc)];
    let copies = || vec![copy(1, machine('a'), CopyRotation::In)];
    harness.apply(&local(), copies(), &first).await.unwrap();

    // A replacement Caddy took the socket: the old load names another Container.
    let replaced = [caddy_container(0xd)];
    assert_eq!(
        harness.publisher.recheck(&machine('a'), &replaced).await,
        ProxyProof::Unknown
    );
    assert_eq!(
        harness.publisher.subscribe().borrow().evidence,
        RouteEvidence::Unknown
    );
    let reloaded = harness.apply(&local(), copies(), &replaced).await.unwrap();
    assert_eq!(reloaded.evidence, settled(&[1]));

    // Something else loaded Caddy.
    harness.admin.lock().unwrap().config = r#"{"apps":{"http":{"@id":"other"}}}"#.to_owned();
    assert_eq!(
        harness.publisher.recheck(&machine('a'), &replaced).await,
        ProxyProof::Unknown
    );
    let routes = harness.publisher.subscribe().borrow().clone();
    assert_eq!(routes.evidence, RouteEvidence::Unknown);
    assert_eq!(routes.addresses, None);
}

#[tokio::test]
async fn a_server_taking_no_ingress_must_confirm_that_no_web_listener_remains() {
    let mut harness = Harness::new();
    let (runtime, _) = crate::docker::test_support::fake_runtime_with(Default::default()).await;
    harness.publisher.docker = Some(runtime.local_docker());
    let off = Machine {
        accepts_ingress: false,
        ..local()
    };
    let copies = || vec![copy(1, machine('a'), CopyRotation::In)];

    let unloaded = harness.apply(&off, copies(), &[]).await.unwrap();
    assert_eq!(unloaded.addresses, Some(BTreeMap::new()));
    assert_eq!(
        harness.publisher.recheck(&off.id, &[]).await,
        ProxyProof::Retired
    );
    std::fs::write(harness.config_file(), "{}").unwrap();
    assert_eq!(
        harness.publisher.recheck(&off.id, &[]).await,
        ProxyProof::Unknown
    );
    let restored = harness.apply(&off, copies(), &[]).await.unwrap();
    assert_eq!(restored.addresses, Some(BTreeMap::new()));
    harness.start_caddy("{}");
    assert_eq!(
        harness.publisher.recheck(&off.id, &[]).await,
        ProxyProof::Unknown
    );
    let unpinned = harness.apply(&off, copies(), &[]).await.unwrap();
    assert_eq!(unpinned.addresses, None);
    let loaded = harness
        .apply(&off, copies(), &[caddy_container(0xc)])
        .await
        .unwrap();

    assert_eq!(loaded.addresses, Some(BTreeMap::new()));
    assert_eq!(loaded.with_door, Some(BTreeMap::new()));
    let file: Value = serde_json::from_str(&harness.file()).unwrap();
    assert_eq!(
        file.pointer("/apps/http/servers"),
        Some(&serde_json::json!({}))
    );

    // A route loaded while the role was on leaves Caddy, and its ack, once it is off again.
    let caddy = [caddy_container(0xc)];
    let on = harness.apply(&local(), copies(), &caddy).await.unwrap();
    assert_eq!(dialed(&on), Some(BTreeSet::from([id(1)])));
    let withdrawn = harness.apply(&off, copies(), &caddy).await.unwrap();
    assert_eq!(withdrawn.addresses, Some(BTreeMap::new()));
    assert_eq!(withdrawn.evidence, RouteEvidence::settled(&BTreeMap::new()));
    for config in [harness.file(), harness.admin.lock().unwrap().config.clone()] {
        let config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(
            config.pointer("/apps/http/servers"),
            Some(&serde_json::json!({}))
        );
    }
}

#[tokio::test]
async fn a_retired_proxy_can_confirm_only_the_copies_its_dns_helper_loaded() {
    use crate::{dns, docker::Scans, owners::ViewedMachines, serving::Serving};
    use tokio::sync::watch;

    let mut harness = Harness::new();
    let (runtime, docker) =
        crate::docker::test_support::fake_runtime_with(Default::default()).await;
    harness.publisher.docker = Some(runtime.local_docker());
    let run = harness.dir.0.join("run");
    let mut store = crate::machine::test_support::founder(&harness.dir.0.join("store"), "edge");
    let active = store.record().clone();
    let machine = store
        .update(
            ployz_core::MachineUpdate {
                accepts_ingress: Some(false),
                ..Default::default()
            },
            &[],
        )
        .unwrap();
    let mut record = store.record().clone();
    record.set_assignments_for_test(vec![machine.clone()]);
    let mut user = copy(1, machine.id, CopyRotation::In);
    user.try_update(|parts| {
        parts.address = Some(ployz_core::ContainerAddress(
            machine.subnet.container_hosts().next().unwrap(),
        ));
    })
    .unwrap();
    let rows = vec![user];
    let mut view = ViewedMachines::new(vec![machine.clone()], Vec::new());
    view.inspect_for_test(&machine, Some(rows.clone()));
    let (dns, mut helper) = dns::TestHelper::paired(&run, dns::Binding::of(&record).unwrap()).await;
    let (serving, routes) = Serving::new(dns, harness.publisher);
    let (role, records) = watch::channel(Arc::new(record));
    let (_owner, views) = watch::channel(Some(Arc::new(view)));
    let (scan, scans) = watch::channel(Scans {
        containers: Some(Arc::new(rows)),
        volumes: None,
    });
    let stop = CancellationToken::new();
    let handle = tokio::spawn(serving.run(records, views, scans, stop.clone()));
    let read = || routes.read(None, None);
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    helper.poll();
    let loaded = read().await;
    let RouteEvidence::Bounded(answer) = loaded.evidence else {
        panic!("no proxy runs here and DNS loaded the healthy copy");
    };
    assert!(ployz_core::routes_all(
        answer.get(&api()).unwrap(),
        &BTreeSet::from([id(1)])
    ));
    assert_eq!(
        answer.get(&api()).and_then(|routes| routes.get(&id(1))),
        Some(&ployz_core::Routed::DnsOnly)
    );
    assert_eq!(loaded.addresses, Some(BTreeMap::new()));
    *docker.existing_container.lock().unwrap() = Some(serde_json::json!({"Id": "c".repeat(64)}));
    assert_eq!(
        read().await.evidence,
        RouteEvidence::Unknown,
        "Docker saw a new proxy before the owner presented its next scan"
    );
    docker.existing_container.lock().unwrap().take();
    assert!(matches!(read().await.evidence, RouteEvidence::Bounded(_)));
    let prior = scan.send_replace(Scans::default());
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    scan.send_replace(prior);
    assert!(matches!(read().await.evidence, RouteEvidence::Bounded(_)));
    role.send_replace(Arc::new(active));
    let _ = read().await;
    helper.poll();
    assert_eq!(
        read().await.evidence,
        RouteEvidence::Unknown,
        "an old profile cannot keep claiming retirement after the ingress role is enabled"
    );
    helper.stop().await;
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    stop.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_https_route_without_certificates_is_never_served_in_plain_http() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");

    let routes = harness
        .apply(
            &local(),
            vec![https_only(copy(1, machine('a'), CopyRotation::In))],
            &[caddy_container(0xc)],
        )
        .await
        .unwrap();

    // Only the Tunnel door, which terminates TLS itself, dials it.
    assert_eq!(dialed(&routes), Some(BTreeSet::new()));
    assert_eq!(
        routes.with_door.unwrap().get(&api()),
        Some(&BTreeSet::from([id(1)]))
    );
    let config: Value = serde_json::from_str(&harness.file()).unwrap();
    let servers = config.pointer("/apps/http/servers").unwrap();
    assert!(
        !servers.to_string().contains(":443"),
        "no listener answers HTTPS without a certificate"
    );
    let public = servers.pointer("/srv1/routes").unwrap().to_string();
    assert!(!public.contains("10.210.1.2:80"), "{public}");
}

#[path = "https.rs"]
mod https;
#[path = "real_caddy.rs"]
mod real_caddy;

#[tokio::test]
async fn a_proxy_ack_waits_for_dns_and_rechecks_both_running_consumers() {
    use crate::{dns, docker::Scans, owners::ViewedMachines, serving::Serving};
    use tokio::sync::watch;

    let mut harness = Harness::new();
    harness.start_caddy("{}");
    let run = harness.dir.0.join("run");
    let store = crate::machine::test_support::founder(&harness.dir.0.join("store"), "edge");
    let mut record = store.record().clone();
    let mut machine = record.machine().unwrap().clone();
    machine.accepts_ingress = true;
    record.set_assignments_for_test(vec![machine.clone()]);
    let (dns, mut helper) = dns::TestHelper::paired(&run, dns::Binding::of(&record).unwrap()).await;
    let publisher = Publisher::new(&harness.dir.0.join("data"), &run, None).unwrap();
    let (serving, routes) = Serving::new(dns.clone(), publisher);
    let mut caddy = caddy_container(0xc);
    caddy
        .try_update(|parts| {
            parts.machine_id = machine.id;
            parts.address = None;
        })
        .unwrap();
    let mut user = copy(1, machine.id, CopyRotation::In);
    user.try_update(|parts| {
        parts.address = Some(ployz_core::ContainerAddress(
            machine.subnet.container_hosts().next().unwrap(),
        ));
    })
    .unwrap();
    let rows = vec![caddy, user];
    let mut view = ViewedMachines::new(vec![machine.clone()], Vec::new());
    view.inspect_for_test(&machine, Some(rows.clone()));
    let binding = dns::Binding::of(&record).unwrap();
    let (active, records) = watch::channel(Arc::new(record));
    let (owner, views) = watch::channel(Some(Arc::new(view)));
    let (scan, scans) = watch::channel(Scans {
        containers: Some(Arc::new(rows)),
        volumes: None,
    });
    let stop = CancellationToken::new();
    let handle = tokio::spawn(serving.run(records, views, scans, stop.clone()));
    let read = || routes.read(None, None);
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    assert!(harness.live_marker().is_some(), "HTTP was loaded");
    helper.poll();
    assert_eq!(read().await.evidence, settled(&[1]));
    let prior = scan.borrow().clone();
    scan.send_modify(|current| {
        current.containers = Some(Arc::new(vec![
            prior.containers.as_ref().unwrap().first().unwrap().clone(),
        ]));
    });
    assert_eq!(
        read().await.evidence,
        RouteEvidence::Unknown,
        "Docker no longer lists the copy"
    );
    scan.send_replace(prior);
    assert_eq!(read().await.evidence, settled(&[1]));
    harness.admin.lock().unwrap().config = "{}".to_owned();
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    assert_eq!(read().await.evidence, settled(&[1]));
    stop.cancel();
    handle.await.unwrap().unwrap();

    let marker = harness.live_marker().unwrap();
    let answers = std::fs::read(run.join("dns.json")).unwrap();
    let previous = owner.send_replace(None);
    let daemon = dns::TestHelper::reopen(&dns, &run, binding).await;
    let publisher = Publisher::new(&harness.dir.0.join("data"), &run, None).unwrap();
    let (new, routes) = Serving::new(daemon, publisher);
    let stop = CancellationToken::new();
    let handle = tokio::spawn(new.run(
        active.subscribe(),
        owner.subscribe(),
        scan.subscribe(),
        stop.clone(),
    ));
    let read = || routes.read(None, None);
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    tokio::time::resume();
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    assert_eq!(
        harness.live_marker().as_ref(),
        Some(&marker),
        "a missing view withdrew live HTTP on restart"
    );
    assert!(
        std::fs::read(run.join("dns.json")).unwrap() == answers,
        "a missing view withdrew live DNS on restart"
    );
    owner.send_replace(previous);
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    helper.poll();
    assert_eq!(read().await.evidence, settled(&[1]));
    helper.stop().await;
    assert_eq!(read().await.evidence, RouteEvidence::Unknown);
    stop.cancel();
    handle.await.unwrap().unwrap();
}

/// Every handler named `name` under `value`, in the order Caddy meets them.
fn handlers<'a>(value: &'a Value, name: &str) -> Vec<&'a Value> {
    match value {
        Value::Object(fields) => {
            let mut found: Vec<&Value> = fields
                .values()
                .flat_map(|field| handlers(field, name))
                .collect();
            if fields.get("handler").and_then(Value::as_str) == Some(name) {
                found.insert(0, value);
            }
            found
        }
        Value::Array(items) => items.iter().flat_map(|item| handlers(item, name)).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
    }
}

fn raised(route: &Value) -> Vec<(String, u64)> {
    handlers(route, "error")
        .into_iter()
        .map(|error| {
            (
                error["error"].as_str().unwrap().to_owned(),
                error["status_code"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn caddy_answers_a_stopped_app_and_an_unknown_hostname_with_their_own_error_pages() {
    let mut harness = Harness::new();
    harness.start_caddy("{}");
    let mut stopped = copy(1, machine('a'), CopyRotation::In);
    stopped
        .try_update(|parts| {
            parts.runtime = ployz_core::ContainerRuntimeObservation::Exited { code: 137 };
        })
        .unwrap();

    harness
        .apply(&local(), vec![stopped], &[caddy_container(0xc)])
        .await
        .unwrap();

    let config: Value = serde_json::from_str(&harness.admin.lock().unwrap().config).unwrap();
    assert_eq!(
        config,
        serde_json::from_str::<Value>(&harness.file()).unwrap()
    );
    let servers = config
        .pointer("/apps/http/servers")
        .unwrap()
        .as_object()
        .unwrap();
    for (name, server) in servers {
        let routes = server["routes"].as_array().unwrap();
        let site = routes
            .iter()
            .find(|route| route.pointer("/match/0/host/0") == Some(&"api.example".into()));
        if let Some(site) = site {
            assert_eq!(raised(site), [("NOT_RUNNING".to_owned(), 503)], "{name}");
            assert!(handlers(site, "reverse_proxy").is_empty(), "{name}");
        } else {
            assert_ne!(
                name, "srv1",
                "the public listener has the stopped app's site"
            );
        }
        let catch_all = routes.last().unwrap();
        assert!(catch_all.get("match").is_none(), "{name}");
        assert_eq!(
            raised(catch_all),
            [("NOT_DEPLOYED".to_owned(), 404)],
            "{name}"
        );

        // One route answers every site's errors, by the code each failure carries.
        let errors = server["errors"]["routes"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{name}");
        assert!(errors[0].get("match").is_none(), "{name}");
        let codes = handlers(&errors[0], "map")
            .into_iter()
            .find(|map| map["source"] == "{http.error.status_code} {http.error.message}")
            .unwrap();
        assert_eq!(codes["defaults"][0], "INTERNAL_ERROR", "{name}");
        let code_of = |key: &str, input: &str| {
            codes["mappings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|mapping| mapping[key] == input)
                .map(|mapping| mapping["outputs"][0].clone())
        };
        assert_eq!(
            code_of("input", "503 NOT_RUNNING"),
            Some("NOT_RUNNING".into())
        );
        assert_eq!(
            code_of("input", "404 NOT_DEPLOYED"),
            Some("NOT_DEPLOYED".into())
        );
        assert_eq!(
            code_of("input_regexp", "^50[234]"),
            Some("NO_RESPONSE".into())
        );
        // Only a stopped app asks the visitor to come back.
        let retries: Vec<&Value> = errors[0]
            .pointer("/handle/0/routes/0/handle/0/routes")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step.to_string().contains("Retry-After"))
            .collect();
        assert_eq!(retries.len(), 1, "{name}");
        assert_eq!(
            retries[0]["match"],
            serde_json::json!([{"vars": {"{ployz_error}": ["NOT_RUNNING"]}}]),
            "{name}"
        );
    }
    assert!(servers.contains_key("srv1") && servers.contains_key("srv2"));
}
