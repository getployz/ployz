//! The Publisher against a real Caddy process, at the paths the system Caddy's mounts use.
//!
//! Needs `/run/ingress` writable and port 80 free, so it runs only inside a private
//! mount and network namespace with `PLOYZ_REAL_CADDY` naming a Caddy binary:
//! `sudo unshare -mn sh -c 'mount -t tmpfs tmpfs /run && ip link set lo up && PLOYZ_REAL_CADDY=$(command -v caddy) <test binary> --ignored real_caddy'`.

#![expect(clippy::disallowed_methods, reason = "the proof spawns its own Caddy")]

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::http::{HeaderMap, StatusCode};
use ployz_core::{
    ContainerAddress, ContainerObservation, CopyRotation, IngressHost, IngressLogin, Machine,
    PortPublication, service_containers,
};
use ployz_decide::caddy_load::RouteEvidence;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
};

use super::{api, caddy_container, id, settled};
use crate::{
    ingress::tests::reachable::{copy, local, machine},
    ingress::{Publisher, caddy},
    test_dir::TestDir,
};
use ployz_core::reach::Reach;

const RUN_DIR: &str = "/run";

fn spawn_caddy(data_dir: &Path, caddy: &str) -> Child {
    Command::new(caddy)
        .kill_on_drop(true)
        .args(["run", "--config"])
        .arg(data_dir.join(caddy::CONFIG_FILE))
        .env(
            "CADDY_ADMIN",
            format!("unix/{RUN_DIR}/{}", caddy::ADMIN_SOCKET),
        )
        .env("HOME", data_dir)
        .spawn()
        .unwrap()
}

async fn until_admin_answers() {
    let socket = Path::new(RUN_DIR).join(caddy::ADMIN_SOCKET);
    for _ in 0..200 {
        if tokio::net::UnixStream::connect(&socket).await.is_ok() {
            return;
        }
        // real-wait: Caddy binds its admin socket in another process.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("Caddy's admin never answered");
}

/// A copy of `service` at `hostname` on loopback `port`, with `login` when gated.
fn upstream_copy(
    suffix: u8,
    service: &str,
    hostname: &str,
    port: u16,
    login: Option<IngressLogin>,
) -> ContainerObservation {
    let mut copy = copy(suffix, machine('a'), CopyRotation::In);
    copy.try_update(|parts| {
        parts.resolved_spec.name = ployz_core::ServiceName::parse(service).unwrap();
        parts.address = Some(ContainerAddress([127, 0, 0, 1].into()));
        for port_publication in &mut parts.resolved_spec.ports {
            if let PortPublication::Ingress {
                hostname: published,
                container_port,
                login: gate,
                ..
            } = port_publication
            {
                *published = IngressHost::parse(hostname).unwrap();
                *container_port = port.try_into().unwrap();
                gate.clone_from(&login);
            }
        }
    })
    .unwrap();
    copy
}

async fn apply(
    publisher: &mut Publisher,
    local: &Machine,
    copies: Vec<ContainerObservation>,
    caddies: &[ContainerObservation],
) -> std::io::Result<crate::ingress::PublishedRoutes> {
    let containers = service_containers(copies);
    let pass = Reach::new(local.id).pass(&containers, &Default::default(), &Default::default());
    publisher
        .apply(local, &pass, &BTreeMap::new(), caddies)
        .await
}

async fn get(host: &str, path: &str) -> (StatusCode, HeaderMap, String) {
    let response = ployz_core::http_client()
        .get(format!("http://127.0.0.1:80{path}"))
        .header("Host", host)
        .send()
        .await
        .unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    (status, headers, response.text().await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Caddy binary and a private network namespace"]
async fn real_caddy_serves_the_confirmed_load_and_keeps_serving_without_the_daemon() {
    let Ok(binary) = std::env::var("PLOYZ_REAL_CADDY") else {
        return;
    };
    let data = TestDir::new("ingress-real-caddy");
    let hits = Arc::new(Mutex::new(Vec::<String>::new()));
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = upstream.local_addr().unwrap().port();
    let seen = Arc::clone(&hits);
    tokio::spawn(
        axum::serve(
            upstream,
            axum::Router::new().fallback(move |headers: HeaderMap| {
                let seen = Arc::clone(&seen);
                async move {
                    let host = headers
                        .get("x-forwarded-host")
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned();
                    seen.lock().unwrap().push(host);
                    format!(
                        "proto={} for={}",
                        headers.get("x-forwarded-proto").unwrap().to_str().unwrap(),
                        headers.get("x-forwarded-for").unwrap().to_str().unwrap(),
                    )
                }
            }),
        )
        .into_future(),
    );
    let gate = IngressLogin::new(vec![], vec![], None).unwrap();
    let copies = || {
        vec![
            upstream_copy(1, "api", "api.example", port, None),
            upstream_copy(2, "admin", "admin.example", port, Some(gate.clone())),
        ]
    };
    let caddy_one = [caddy_container(0xc)];

    let mut publisher = Publisher::new(&data.0, Path::new(RUN_DIR), None).unwrap();
    // No Caddy yet: the file is written, and nothing is acked from it.
    let unloaded = apply(&mut publisher, &local(), copies(), &[])
        .await
        .unwrap();
    assert_eq!(unloaded.evidence, RouteEvidence::Unknown);
    let mut process = spawn_caddy(&data.0, &binary);
    until_admin_answers().await;
    // Caddy reads the file at start, but only the admin's report of the load acks it.
    let (status, ..) = get("api.example", "/").await;
    assert_eq!(status, StatusCode::OK);
    let loaded = apply(&mut publisher, &local(), copies(), &caddy_one)
        .await
        .unwrap();
    assert!(matches!(loaded.evidence, RouteEvidence::Bounded(_)));
    assert_eq!(
        loaded.evidence.answer(&BTreeMap::from([(
            api(),
            ployz_core::Asked::Copies([id(1)].into())
        )])),
        settled(&[1]).answer(&BTreeMap::from([(
            api(),
            ployz_core::Asked::Copies([id(1)].into())
        )]))
    );

    let (status, headers, body) = get("api.example", "/").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "proto=http for=127.0.0.1");
    assert_eq!(headers.get("ployz-server").unwrap(), machine('a').as_str());
    assert!(headers.contains_key("ployz-request-id"));
    let (status, _, trace) = get("api.example", "/.well-known/ployz/trace").await;
    assert_eq!(status, StatusCode::OK);
    assert!(trace.contains("status=ok\n"), "{trace}");
    let (status, headers, _) = get("nothing.example", "/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers.get("ployz-error").unwrap(), "NOT_DEPLOYED");

    // The gate isn't running, so the gated site reaches no upstream.
    let (status, ..) = get("admin.example", "/").await;
    assert!(status.is_server_error(), "{status}");
    assert!(
        !hits
            .lock()
            .unwrap()
            .iter()
            .any(|host| host == "admin.example")
    );

    // HTTPS is unavailable without certificates: nothing listens.
    assert!(
        tokio::net::TcpStream::connect("127.0.0.1:443")
            .await
            .is_err()
    );

    // The daemon stops: Caddy keeps serving the last load.
    drop(publisher);
    assert_eq!(get("api.example", "/").await.0, StatusCode::OK);

    // Caddy restarts from the file while the daemon is away, then a new daemon confirms it.
    process.kill().await.unwrap();
    let mut process = spawn_caddy(&data.0, &binary);
    until_admin_answers().await;
    assert_eq!(get("api.example", "/").await.0, StatusCode::OK);
    let mut publisher = Publisher::new(&data.0, Path::new(RUN_DIR), None).unwrap();
    let confirmed = apply(&mut publisher, &local(), copies(), &caddy_one)
        .await
        .unwrap();
    assert!(confirmed.addresses.is_some());
    assert_eq!(
        publisher.recheck(&machine('a'), &caddy_one).await,
        ployz_decide::caddy_load::ProxyProof::Serving
    );

    // A withdrawal: once loaded, the copy is out of Caddy and out of the evidence.
    let withdrawn = apply(&mut publisher, &local(), vec![], &caddy_one)
        .await
        .unwrap();
    assert_eq!(withdrawn.evidence, RouteEvidence::settled(&BTreeMap::new()));
    let (status, headers, _) = get("api.example", "/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers.get("ployz-error").unwrap(), "NOT_DEPLOYED");

    fail_over_after_a_warm_connection_stalls(&mut publisher, port, &caddy_one).await;
    process.kill().await.unwrap();
}

async fn fail_over_after_a_warm_connection_stalls(
    publisher: &mut Publisher,
    healthy_port: u16,
    caddies: &[ContainerObservation],
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let stalled = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut lines = BufReader::new(&mut socket).lines();
        while !lines.next_line().await.unwrap().unwrap().is_empty() {}
        socket
            .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
            .await
            .unwrap();
        socket
    });
    let copies = vec![
        upstream_copy(1, "api", "api.example", healthy_port, None),
        upstream_copy(2, "api", "api.example", port, None),
    ];
    apply(publisher, &local(), copies, caddies).await.unwrap();

    let mut warmed = false;
    for _ in 0..32 {
        // real-wait: a visitor to the real proxy gives up after one second.
        let (status, _, _) = tokio::time::timeout(Duration::from_secs(1), get("api.example", "/"))
            .await
            .expect("a stalled upstream connection cost the visitor its request");
        if status == StatusCode::NO_CONTENT {
            warmed = true;
        } else {
            assert_eq!(status, StatusCode::OK);
        }
    }
    assert!(warmed);
    drop(stalled.await.unwrap());
}
