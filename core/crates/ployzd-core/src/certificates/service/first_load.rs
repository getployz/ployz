//! A daemon restart's first Caddy load with a pin already held.

use std::sync::{Arc, Mutex};

use axum::{
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use ployz_core::{
    Admission, ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
    ContainerRuntimeObservation, CopyRotation, HealthObservation, HttpProtocol, Namespace,
    PortPublication, ResolvedServiceSpec, ServiceName,
};
use serde_json::{Value, json};

use super::*;
use crate::{dns, docker::Scans, ingress::Publisher, serving::Serving};

#[derive(Default)]
struct Admin {
    config: String,
    etag: u64,
    loads: Vec<String>,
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
            admin.config = String::from_utf8(body.to_vec()).unwrap();
            let loaded = admin.config.clone();
            admin.loads.push(loaded);
            admin.etag += 1;
            StatusCode::OK.into_response()
        }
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

fn row(suffix: u8, machine: &Machine, host: &str) -> ContainerObservation {
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": "a".repeat(32),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "example.test/image", "pull_policy": "missing" },
        "ports": [PortPublication::Ingress {
            hostname: IngressHost::parse(host).unwrap(),
            load_balancer_port: 80.try_into().unwrap(),
            container_port: 80.try_into().unwrap(),
            http_protocol: HttpProtocol::Https,
            login: None,
        }],
    }))
    .unwrap();
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: Some(CopyRotation::In),
        r#gen: None,
        container_id: ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap(),
        display_name: format!("api-{suffix}"),
        created_at_unix_nanos: 0,
        machine_id: machine.id,
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: Some(ContainerAddress(
            machine
                .subnet
                .container_hosts()
                .nth(usize::from(suffix))
                .unwrap(),
        )),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: Some(Admission::Signed),
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

fn caddy(machine: &Machine) -> ContainerObservation {
    let mut caddy = row(0xc, machine, "unused.example.com");
    caddy
        .try_update(|parts| {
            parts.namespace = Namespace::system();
            parts.resolved_spec.name = ServiceName::parse("ingress").unwrap();
            parts.resolved_spec.ports.clear();
            parts.address = None;
        })
        .unwrap();
    caddy
}

fn pins(config: &str, host: &str) -> bool {
    let config: Value = serde_json::from_str(config).unwrap_or_default();
    config
        .pointer("/apps/http/servers/srv0/tls_connection_policies")
        .is_some_and(|policies| policies.to_string().contains(host))
}

/// One daemon life of Serving: its view unknown until owners answer, then whole. Returns
/// the loads Caddy took once one carries the pin, or once any arrives when `pinned` is off.
#[expect(clippy::too_many_arguments, reason = "one daemon life's inputs")]
async fn life(
    lab: &Lab,
    dns: dns::DnsService,
    helper: &mut dns::TestHelper,
    run: &Path,
    scans: watch::Receiver<Scans>,
    view: MachinesSnapshot,
    admin: &Mutex<Admin>,
    pinned: bool,
) -> Vec<String> {
    let before = admin.lock().unwrap().loads.len();
    let publisher = Publisher::new(&lab.data, run, None).unwrap();
    let (serving, routes) = Serving::new(dns, publisher);
    let serving = serving.with_certificates(lab.certificates.clone());
    let stop = CancellationToken::new();
    lab.views.send_replace(None);
    let task = tokio::spawn(serving.run(
        lab.records.subscribe(),
        lab.views.subscribe(),
        scans,
        stop.clone(),
    ));
    let _ = routes.read(Some(200), None).await;
    lab.views.send_replace(view);
    let host = "app.example.com";
    let loads = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let _ = routes.read(Some(200), None).await;
            helper.poll();
            let loads: Vec<String> = admin
                .lock()
                .unwrap()
                .loads
                .iter()
                .skip(before)
                .cloned()
                .collect();
            if loads.iter().any(|config| !pinned || pins(config, host)) {
                break loads;
            }
        }
    })
    .await
    .expect("Caddy is loaded");
    stop.cancel();
    task.await.unwrap().unwrap();
    loads
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_loads_caddy_with_its_held_pins_or_without_an_index_it_cannot_read() {
    let ca = ca();
    let mut lab = Lab::new(&ca).await;
    let app = "app.example.com";
    lab.publish(set(&ca, app)).await;

    let run = lab.dir.path().join("run");
    std::fs::create_dir_all(run.join("ingress/caddy")).unwrap();
    let admin = Arc::new(Mutex::new(Admin {
        config: "{}".to_owned(),
        ..Admin::default()
    }));
    let listener = tokio::net::UnixListener::bind(run.join("ingress/caddy/admin.sock")).unwrap();
    let router = axum::Router::new()
        .fallback(self::admin)
        .with_state(Arc::clone(&admin));
    tokio::spawn(axum::serve(listener, router).into_future());

    let record = lab.records.borrow().clone();
    let machine = record.machine().unwrap().clone();
    let rows = vec![caddy(&machine), row(1, &machine, app)];
    let mut view = ViewedMachines::new(vec![machine.clone()], Vec::new());
    view.inspect_for_test(&machine, Some(rows.clone()));
    let view = Some(Arc::new(view));
    let binding = dns::Binding::of(&record).unwrap();
    let (dns, mut helper) = dns::TestHelper::paired(&run, binding).await;
    let (_scan, scans) = watch::channel(Scans {
        containers: Some(Arc::new(rows)),
        volumes: None,
        domains: None,
    });

    let first = life(
        &lab,
        dns.clone(),
        &mut helper,
        &run,
        scans.clone(),
        view.clone(),
        &admin,
        true,
    );
    assert!(first.await.iter().any(|config| pins(config, app)));

    lab.restart(None).await;
    let daemon = dns::TestHelper::reopen(&dns, &run, binding).await;
    let loads = life(
        &lab,
        daemon,
        &mut helper,
        &run,
        scans.clone(),
        view.clone(),
        &admin,
        true,
    );
    assert!(
        loads.await.iter().all(|config| pins(config, app)),
        "a restart loaded Caddy without the pin it holds"
    );

    std::fs::write(Index::path(&lab.data.join("certificates")), b"{").unwrap();
    lab.restart(None).await;
    let daemon = dns::TestHelper::reopen(&dns, &run, binding).await;
    let loads = life(&lab, daemon, &mut helper, &run, scans, view, &admin, false);
    assert!(
        !loads.await.iter().any(|config| pins(config, app)),
        "an index that cannot be read serves nothing, and never holds up the load"
    );
    lab.shutdown.cancel();
}
