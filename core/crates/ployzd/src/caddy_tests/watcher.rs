//! Caddy watcher recovery at the Corrosion HTTP boundary.

use super::{ingress, observation, reserved};
use crate::{
    corrosion::{
        ApiClient, CertificateMaterial, CertificateRow, Error as CorrosionError, ReplicatedStore,
        fake_cluster::events,
    },
    ingress::caddy::{CONFIG_FILE, CaddyAdmin, Error as CaddyError, Marker, run},
    ingress::{WATCH_DEBOUNCE, watch_caddy},
};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::StreamExt;
use ployz_core::{
    AdvertisedEndpoint, ContainerAddress, ContainerId, ContainerObservation,
    ContainerRuntimeObservation, CopyRotation, HttpProtocol, MACHINE_API_PORT, Machine, MachineId,
    MachineName, WireGuardPublicKey,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{advance, pause, resume, timeout},
};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn reconciles_resnapshots_and_retries_protocol_failures() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(run(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        directory.join("missing-admin.sock"),
        None,
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
    ));

    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    state.replace(observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    wait_for_caddyfile(&caddyfile, "10.210.1.3:80").await;

    state.replace(observation(
        3,
        &machine.id,
        "api",
        Some([10, 210, 1, 4]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(
        b"{\"columns\":[\"id\",\"container\"]}\n{\"row\":[1,[\"replacement\",\"snapshot\"]]}\n{\"eoq\":{\"time\":0.0}}\n",
    );
    let caddy = wait_for_caddyfile(&caddyfile, "10.210.1.4:80").await;
    assert!(!caddy.contains("10.210.1.3:80"), "{caddy}");

    state.replace(observation(
        4,
        &machine.id,
        "api",
        Some([10, 210, 1, 5]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    let caddy = wait_for_caddyfile(&caddyfile, "10.210.1.5:80").await;
    assert!(!caddy.contains("10.210.1.4:80"), "{caddy}");

    state.send(b"{\"row\":[1,[]]}\n");
    state.replace(observation(
        5,
        &machine.id,
        "api",
        Some([10, 210, 1, 6]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state
        .wait_until("Caddy watcher did not resubscribe", |state| {
            state.container_opens.load(Ordering::SeqCst) >= 2
        })
        .await;
    wait_for_caddyfile(&caddyfile, "10.210.1.6:80").await;
    assert!(!watcher.is_finished(), "watcher failure exited the plane");

    state.stall_container.store(true, Ordering::SeqCst);
    state.send(b"{\"row\":[1,[]]}\n");
    state
        .wait_until(
            "Caddy watcher did not begin a stalled subscription",
            |state| state.container_opens.load(Ordering::SeqCst) >= 3,
        )
        .await;
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(1), watcher)
        .await
        .expect("Caddy watcher ignored shutdown during subscription")
        .unwrap()
        .unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn first_snapshot_loads_immediately_and_bursts_load_only_the_latest_snapshot() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let config_file = directory.join(CONFIG_FILE);
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        config_file,
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    let first = timeout(Duration::from_millis(250), load_rx.recv())
        .await
        .expect("first load waited for debounce")
        .unwrap();
    assert!(first.contains("10.210.1.2:80"), "{first}");

    state.mutate(|container| {
        container
            .labels
            .insert("unrelated.example/changed".into(), "true".into());
    });
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    assert!(
        timeout(Duration::from_millis(500), load_rx.recv())
            .await
            .is_err(),
        "unrelated Container Observation churn loaded Caddy"
    );

    pause();
    state.replace(observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    settle().await;
    advance(WATCH_DEBOUNCE / 3).await;
    state.replace(observation(
        3,
        &machine.id,
        "api",
        Some([10, 210, 1, 4]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(
        b"{\"columns\":[\"id\",\"container\"]}\n{\"row\":[1,[\"replacement\",\"snapshot\"]]}\n",
    );
    settle().await;
    advance(WATCH_DEBOUNCE * 2).await;
    settle().await;
    assert!(
        load_rx.try_recv().is_err(),
        "incomplete snapshot loaded before it ended"
    );
    state.replace(observation(
        4,
        &machine.id,
        "api",
        Some([10, 210, 1, 5]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"row\":[1,[\"replacement\",\"snapshot\"]]}\n{\"eoq\":{\"time\":0.0}}\n");
    settle().await;
    advance(WATCH_DEBOUNCE).await;
    resume();
    let after_snapshot = timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("completed snapshot did not load after quiet")
        .unwrap();
    assert!(after_snapshot.contains("10.210.1.5:80"), "{after_snapshot}");
    assert!(
        !after_snapshot.contains("10.210.1.4:80"),
        "{after_snapshot}"
    );

    pause();
    state.replace(observation(
        5,
        &machine.id,
        "api",
        Some([10, 210, 1, 6]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    settle().await;
    advance(WATCH_DEBOUNCE / 3).await;
    state.replace(observation(
        6,
        &machine.id,
        "api",
        Some([10, 210, 1, 7]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send_certificates(b"{\"change\":[\"update\",1,[],1]}\n");
    settle().await;
    advance(WATCH_DEBOUNCE / 3).await;
    state.replace(observation(
        7,
        &machine.id,
        "api",
        Some([10, 210, 1, 8]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    settle().await;

    advance(WATCH_DEBOUNCE - Duration::from_millis(1)).await;
    settle().await;
    assert!(load_rx.try_recv().is_err(), "burst loaded before quiet");
    advance(Duration::from_millis(1)).await;
    resume();
    let latest = timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("burst did not load after quiet")
        .unwrap();
    assert!(latest.contains("10.210.1.8:80"), "{latest}");
    assert!(!latest.contains("10.210.1.6:80"), "{latest}");
    assert!(!latest.contains("10.210.1.7:80"), "{latest}");
    assert!(load_rx.try_recv().is_err(), "burst produced extra loads");

    pause();
    advance(Duration::from_secs(2)).await;
    state.replace(observation(
        8,
        &machine.id,
        "api",
        Some([10, 210, 1, 9]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    settle().await;
    advance(WATCH_DEBOUNCE).await;
    resume();
    let isolated = timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("isolated update did not load")
        .unwrap();
    assert!(isolated.contains("10.210.1.9:80"), "{isolated}");

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn replacing_the_local_caddy_process_reloads_an_unchanged_projection() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    timeout(Duration::from_millis(250), load_rx.recv())
        .await
        .expect("first Caddy process was not loaded")
        .unwrap();
    state.replace_ingress_id(ContainerId::parse("e".repeat(64)).unwrap());
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");

    timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("replacement Caddy process did not receive the unchanged projection")
        .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_write_without_an_admin_is_loaded_once_the_admin_answers() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let admin_up = Arc::new(AtomicBool::new(false));
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        {
            let admin_up = Arc::clone(&admin_up);
            move || std::future::ready(Ok(admin_up.load(Ordering::SeqCst).then(|| admin.clone())))
        },
    ));

    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    admin_up.store(true, Ordering::SeqCst);
    state.mutate(|container| {
        container
            .labels
            .insert("unrelated.example/changed".into(), "true".into());
    });
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");

    let loaded = timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("an unchanged projection written without an admin was never loaded")
        .unwrap();
    assert!(loaded.contains("10.210.1.2:80"), "{loaded}");

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_store_read_error_does_not_reload_an_unchanged_projection() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    timeout(Duration::from_millis(250), load_rx.recv())
        .await
        .expect("first load waited for debounce")
        .unwrap();
    state.fail_queries.store(true, Ordering::SeqCst);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    state.wait_for_container_queries(2).await;
    state.fail_queries.store(false, Ordering::SeqCst);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    state.wait_for_container_queries(3).await;

    assert!(
        timeout(Duration::from_millis(500), load_rx.recv())
            .await
            .is_err(),
        "a store read error reloaded an unchanged projection"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

/// A Container that starts without taking a route changes only what the trace page shows,
/// so Caddy keeps its load, and with it its passive health counts, until a route changes.
#[tokio::test]
async fn a_trace_only_change_does_not_reload_caddy() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    let first = timeout(Duration::from_millis(250), load_rx.recv())
        .await
        .expect("first load waited for debounce")
        .unwrap();
    assert!(
        first.contains(&format!("server={}\\n", machine.id)),
        "{first}"
    );

    let mut starting = observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    starting
        .try_update(|parts| parts.rotation = Some(CopyRotation::Pending))
        .unwrap();
    state.containers.lock().unwrap().push(starting.clone());
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    state.wait_for_container_queries(2).await;
    assert!(
        timeout(Duration::from_millis(500), load_rx.recv())
            .await
            .is_err(),
        "a Container that took no route reloaded Caddy"
    );

    state.set_rotation(starting.container_id, CopyRotation::In);
    let routed = timeout(Duration::from_secs(5), load_rx.recv())
        .await
        .expect("a new route reloads Caddy")
        .unwrap();
    assert!(routed.contains("10.210.1.3:80"), "{routed}");
    assert!(routed.contains(&format!("{}:2", machine.id)), "{routed}");

    // The old copy leaving routing reloads with the count the deploy ends at, so its
    // removal, which changes no route, leaves nothing stale.
    // The fixture's first Container is the old `api` copy.
    let old = state
        .containers
        .lock()
        .unwrap()
        .first()
        .unwrap()
        .container_id;
    state.set_rotation(old, CopyRotation::Out);
    let left = timeout(Duration::from_secs(5), load_rx.recv())
        .await
        .expect("a route leaving reloads Caddy")
        .unwrap();
    assert!(!left.contains("10.210.1.2:80"), "{left}");
    assert!(left.contains(&format!("{}:1\\n", machine.id)), "{left}");
    state
        .containers
        .lock()
        .unwrap()
        .retain(|container| container.container_id != old);
    let queried = state.container_queries();
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    state.wait_for_container_queries(queried + 1).await;
    assert!(
        timeout(Duration::from_millis(500), load_rx.recv())
            .await
            .is_err(),
        "removing an Out copy reloaded Caddy"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_failed_admin_probe_holds_back_acks_until_the_admin_confirms_the_loaded_config() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let probes = Arc::new(AtomicUsize::new(0));
    state
        .lose_next_transaction_response
        .store(true, Ordering::SeqCst);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        {
            let probes = Arc::clone(&probes);
            move || {
                std::future::ready(if probes.fetch_add(1, Ordering::SeqCst) == 1 {
                    Err(CaddyError::Admin("admin probe timed out".into()))
                } else {
                    Ok(Some(admin.clone()))
                })
            }
        },
    ));

    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;
    state.mutate(|container| {
        container
            .labels
            .insert("unrelated.example/changed".into(), "true".into());
    });
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");

    state.wait_for_ack_transactions(2).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);
    assert!(
        probes.load(Ordering::SeqCst) >= 3,
        "acks waited for an admin that confirms the loaded config"
    );
    assert!(
        load_rx.try_recv().is_err(),
        "an unchanged, loaded input was loaded again"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn periodic_resnapshot_recovers_a_missed_change_notification() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let (route_publishes, mut published) = watch::channel(Default::default());
    // A pass's file work runs on blocking threads, which paused time doesn't wait for, so
    // each step waits for the pass to publish before the clock moves.
    let mut passes = 0;
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    timeout(Duration::from_millis(250), load_rx.recv())
        .await
        .expect("first snapshot was not loaded")
        .unwrap();
    passes += 1;
    timeout(
        Duration::from_secs(1),
        published.wait_for(|p| p.count >= passes),
    )
    .await
    .expect("the first pass did not publish")
    .unwrap();
    settle().await;
    pause();
    state.replace(observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    advance(Duration::from_secs(5)).await;
    settle().await;
    resume();

    let recovered = timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("periodic resnapshot did not recover the missed notification")
        .unwrap();
    assert!(recovered.contains("10.210.1.3:80"), "{recovered}");
    passes += 1;
    timeout(
        Duration::from_secs(1),
        published.wait_for(|p| p.count >= passes),
    )
    .await
    .expect("the recovered pass did not publish")
    .unwrap();
    settle().await;

    pause();
    state.replace(observation(
        3,
        &machine.id,
        "api",
        Some([10, 210, 1, 4]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    state.send(
        b"{\"columns\":[\"id\",\"container\"]}\n{\"row\":[1,[\"replacement\",\"snapshot\"]]}\n",
    );
    settle().await;
    advance(Duration::from_millis(300)).await;
    settle().await;
    assert!(
        load_rx.try_recv().is_err(),
        "an incomplete subscription snapshot was applied after debounce"
    );
    advance(Duration::from_secs(4)).await;
    settle().await;
    assert!(
        load_rx.try_recv().is_err(),
        "an incomplete subscription snapshot bypassed the bounded resnapshot wait"
    );
    advance(Duration::from_secs(1)).await;
    settle().await;
    resume();

    let recovered = timeout(Duration::from_secs(1), load_rx.recv())
        .await
        .expect("periodic resnapshot did not recover the incomplete subscription snapshot")
        .unwrap();
    assert!(recovered.contains("10.210.1.4:80"), "{recovered}");
    assert_eq!(
        state.container_opens.load(Ordering::SeqCst),
        2,
        "stuck snapshot recovery must replace the subscription"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn transient_apply_failure_retries_without_a_replicated_event() {
    let WatcherFixture {
        machine,
        address,
        server,
        directory,
        ..
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let attempts = Arc::new(watch::Sender::new(0));
    let admin = RetryAdmin {
        attempts: Arc::clone(&attempts),
        loads: load_tx,
        release: None,
        running: Arc::default(),
    };
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    timeout(Duration::from_secs(2), load_rx.recv())
        .await
        .expect("failed apply was not retried without another event")
        .unwrap();
    assert_eq!(*attempts.borrow(), 2);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn rotation_flips_reload_caddy_with_in_upstreams() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let mut second = observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    second
        .try_update(|parts| parts.rotation = Some(CopyRotation::Pending))
        .unwrap();
    state.containers.lock().unwrap().push(second.clone());
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(run(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        directory.join("missing-admin.sock"),
        None,
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
    ));
    let caddy = wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    assert!(!caddy.contains("10.210.1.3:80"), "{caddy}");

    state.set_rotation(second.container_id, CopyRotation::In);
    let caddy = wait_for_caddyfile(&caddyfile, "10.210.1.3:80").await;
    assert!(caddy.contains("10.210.1.2:80"), "{caddy}");

    state.set_rotation(first.container_id, CopyRotation::Out);
    wait_for_caddyfile_without(&caddyfile, "10.210.1.2:80").await;

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_down_machine_leaves_caddy_while_another_copy_serves() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let remote = MachineId::parse("b".repeat(32)).unwrap();
    state.containers.lock().unwrap().push(observation(
        2,
        &remote,
        "api",
        Some([10, 210, 2, 2]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    let down = Arc::new(Mutex::new(BTreeSet::new()));
    let load_down = {
        let down = Arc::clone(&down);
        move || std::future::ready(Ok(down.lock().unwrap().clone()))
    };
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(run(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        load_down,
        caddyfile.clone(),
        directory.join("missing-admin.sock"),
        None,
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
    ));
    let caddy = wait_for_caddyfile(&caddyfile, "10.210.2.2:80").await;
    assert!(caddy.contains("10.210.1.2:80"), "{caddy}");

    down.lock().unwrap().insert(remote);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    let caddy = wait_for_caddyfile_without(&caddyfile, "10.210.2.2:80").await;
    assert!(caddy.contains("10.210.1.2:80"), "{caddy}");

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn ingress_reads_only_which_services_it_left_rows_for() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) = watch::channel(Default::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);

    let second = observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    state.containers.lock().unwrap().push(second.clone());
    state.set_rotation(first.container_id, CopyRotation::Out);
    let flipped = next_load(&mut load_rx).await;
    assert!(flipped.contains("10.210.1.3:80"), "{flipped}");
    assert!(!flipped.contains("10.210.1.2:80"), "{flipped}");
    state.wait_for_ack_transactions(2).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&second])]);

    state.write_certificate("example.com", CHALLENGE);
    let challenged = next_load(&mut load_rx).await;
    assert!(challenged.contains("acme-challenge"), "{challenged}");

    let passes = timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.count == 3),
    )
    .await
    .expect("the challenge pass never finished")
    .unwrap()
    .count;
    let queries = state.container_queries();
    pause();
    advance(Duration::from_secs(5)).await;
    settle().await;
    resume();
    state.wait_for_container_queries(queries + 1).await;
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.count > passes),
    )
    .await
    .expect("the resnapshot pass never finished")
    .unwrap();

    assert_eq!(state.ack_transactions(), 2);
    let statements = state.statements.lock().unwrap().clone();
    assert!(
        statements
            .iter()
            .any(|(kind, sql)| *kind == Sent::Transaction
                && sql.starts_with("INSERT INTO ingress_routes")),
        "{statements:?}"
    );
    let reads = statements
        .iter()
        .filter(|(kind, sql)| *kind != Sent::Transaction && sql.contains("ingress_routes"))
        .collect::<Vec<_>>();
    assert_eq!(
        reads,
        vec![&(
            Sent::Query,
            "SELECT service_id FROM ingress_routes WHERE machine_id = ?".to_owned()
        )],
        "the ingress read its acks beyond the Services it left rows for"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn certificate_only_reload_writes_no_ack() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) = watch::channel(Default::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;
    let first_pass = timeout(
        Duration::from_secs(5),
        published.wait_for(|publishes| publishes.count >= 1),
    )
    .await
    .expect("startup's publish pass never finished")
    .unwrap()
    .count;

    state.write_certificate("example.com", CHALLENGE);
    let challenged = next_load(&mut load_rx).await;
    assert!(challenged.contains("acme-challenge"), "{challenged}");
    timeout(
        Duration::from_secs(5),
        published.wait_for(|publishes| publishes.count > first_pass),
    )
    .await
    .expect("the reload's publish pass never finished")
    .unwrap();
    assert_eq!(state.ack_transactions(), 1);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn empty_route_writes_empty_ack() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;

    state.set_rotation(first.container_id, CopyRotation::Out);
    let emptied = next_load(&mut load_rx).await;
    assert!(emptied.contains(r#""error":"NOT_RUNNING""#), "{emptied}");
    state.wait_for_ack_transactions(2).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[])]);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[derive(Clone)]
struct RestartsMidApply {
    loads: mpsc::UnboundedSender<String>,
    running: Arc<Mutex<Option<Marker>>>,
    restart_next: Arc<AtomicBool>,
}

impl CaddyAdmin for RestartsMidApply {
    async fn load(&self, config: &str) -> Result<(), CaddyError> {
        if !self.restart_next.swap(false, Ordering::SeqCst) {
            *self.running.lock().unwrap() = Marker::of(config);
        }
        self.loads.send(config.to_owned()).unwrap();
        Ok(())
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        Ok(BTreeSet::new())
    }

    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        Ok(self.running.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn a_caddy_restarted_before_its_config_file_was_written_is_loaded_again_before_any_ack() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = RestartsMidApply {
        loads: load_tx,
        running: Arc::default(),
        restart_next: Arc::default(),
    };
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        {
            let admin = admin.clone();
            move || std::future::ready(Ok(Some(admin.clone())))
        },
    ));
    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;

    let second = observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    admin.restart_next.store(true, Ordering::SeqCst);
    state.containers.lock().unwrap().push(second.clone());
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    let lost = next_load(&mut load_rx).await;
    assert!(lost.contains("10.210.1.3:80"), "{lost}");
    assert_eq!(state.ack_transactions(), 1);

    let again = next_load(&mut load_rx).await;
    assert!(again.contains("10.210.1.3:80"), "{again}");
    state.wait_for_ack_transactions(2).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first, &second])]);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_sole_copy_withdrawn_for_its_stop_leaves_caddy_and_its_ack() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;

    // How a Volume move's cut leaves its sole copy before it stops: withdrawn, still In.
    state.mutate(|parts| {
        parts.runtime = ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Stopping,
        };
    });
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    let withdrawn = next_load(&mut load_rx).await;
    assert!(
        withdrawn.contains(r#""error":"NOT_RUNNING""#),
        "{withdrawn}"
    );
    assert!(!withdrawn.contains("10.210.1.2:80"), "{withdrawn}");
    state.wait_for_ack_transactions(2).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[])]);

    state.mutate(|parts| {
        parts.runtime = ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Healthy,
        };
    });
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    let running = next_load(&mut load_rx).await;
    assert!(running.contains("10.210.1.2:80"), "{running}");
    state.wait_for_ack_transactions(3).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn removed_service_deletes_its_ack() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;

    state
        .containers
        .lock()
        .unwrap()
        .retain(|container| container.container_id != first.container_id);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    state.wait_for_ack_transactions(2).await;
    let transactions = state.transactions.lock().unwrap().clone();
    let [_, deletes] = transactions.as_slice() else {
        panic!("expected two ack transactions: {}", transactions.len());
    };
    let [deleted] = deletes.as_slice() else {
        panic!("expected one delete statement: {}", deletes.len());
    };
    assert!(
        deleted.query.starts_with("DELETE FROM ingress_routes"),
        "{}",
        deleted.query
    );
    assert_eq!(
        deleted.params,
        vec![json!(machine.id), json!(first.identity().to_string())]
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn committed_ack_with_a_lost_response_is_rewritten_when_the_route_returns() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let mut second = observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    second
        .try_update(|parts| parts.rotation = Some(CopyRotation::Pending))
        .unwrap();
    state.containers.lock().unwrap().push(second.clone());
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;

    state
        .lose_next_transaction_response
        .store(true, Ordering::SeqCst);
    state.set_rotation(second.container_id, CopyRotation::In);
    state.wait_for_ack_transactions(2).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first, &second])]);

    state.set_rotation(second.container_id, CopyRotation::Out);
    state.wait_for_ack_transactions(3).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn ack_written_without_a_caddy_admin() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(run(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        directory.join("missing-admin.sock"),
        None,
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
    ));

    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    state.wait_for_ack_transactions(1).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn no_ack_when_the_caddy_load_fails() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let attempts = Arc::new(watch::Sender::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    let admin = RetryAdmin {
        attempts: Arc::clone(&attempts),
        loads: load_tx,
        release: Some(Arc::clone(&release)),
        running: Arc::default(),
    };
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    timeout(Duration::from_secs(2), load_rx.recv())
        .await
        .expect("failed load was not retried")
        .unwrap();
    assert_eq!(*attempts.borrow(), 2);
    // The retry is held, so only the failed load could have written an ack yet.
    assert_eq!(state.ack_transactions(), 0, "a failed load wrote an ack");
    release.notify_one();
    state.wait_for_ack_transactions(1).await;
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn route_publishes_count_only_this_process() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let first = state.api_container();
    let stale = observation(
        3,
        &machine.id,
        "api",
        Some([10, 210, 1, 4]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    state.transactions.lock().unwrap().push(vec![Statement {
        query: "INSERT INTO ingress_routes (machine_id, service, containers) VALUES (?, ?, ?)"
            .into(),
        params: ack(&machine, &[&stale]),
    }]);
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let attempts = Arc::new(watch::Sender::new(0));
    let admin = RetryAdmin {
        attempts: Arc::clone(&attempts),
        loads: load_tx,
        release: None,
        running: Arc::default(),
    };
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    timeout(
        Duration::from_millis(500),
        attempts.subscribe().wait_for(|attempts| *attempts > 0),
    )
    .await
    .expect("first load was not attempted")
    .unwrap();
    assert_eq!(state.ack_transactions(), 1, "only the stale row exists");
    assert_eq!(
        *published.borrow_and_update(),
        crate::ingress::PublishedRoutes::default(),
        "a stale row is not this process's publish"
    );

    timeout(Duration::from_secs(2), load_rx.recv())
        .await
        .expect("failed load was not retried")
        .unwrap();
    let first_count = timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.count >= 1),
    )
    .await
    .expect("the first publish counts")
    .unwrap()
    .count;
    assert_eq!(
        published.borrow().routes,
        BTreeMap::from([(first.identity(), BTreeSet::from([first.container_id]))]),
        "the publish carries what this process acked"
    );
    assert_eq!(state.ack_transactions(), 2);
    assert_eq!(state.last_acks(), vec![ack(&machine, &[&first])]);

    state.set_rotation(first.container_id, CopyRotation::Out);
    state.wait_for_ack_transactions(3).await;
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.count > first_count),
    )
    .await
    .expect("a later publish counts again")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_follow_the_applied_config_even_when_the_ack_write_fails() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    state.containers.lock().unwrap().push(observation(
        4,
        &machine.id,
        "db",
        Some([10, 210, 1, 5]),
        Vec::new(),
    ));
    state
        .lose_next_transaction_response
        .store(true, Ordering::SeqCst);
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;
    settle().await;
    let published = published.borrow().clone();
    assert_eq!(
        published.count, 0,
        "the lost ack write counted as a publish"
    );
    assert_eq!(
        published.addresses,
        Some(BTreeMap::from([(
            api.identity(),
            BTreeMap::from([(api.container_id, api.address.unwrap())])
        )])),
        "Caddy routes the API copy, and the db copy has no ingress to route"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_follow_a_loaded_config_even_when_the_caddyfile_write_fails() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    std::fs::create_dir_all(directory.join(CONFIG_FILE)).unwrap();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    next_load(&mut load_rx).await;
    let published = timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.is_some()),
    )
    .await
    .expect("Caddy serves the loaded config, so its addresses are recorded")
    .unwrap()
    .clone();
    assert_eq!(
        published.addresses,
        Some(BTreeMap::from([(
            api.identity(),
            BTreeMap::from([(api.container_id, api.address.unwrap())])
        )]))
    );
    assert_eq!(
        published.count, 0,
        "nothing was acked after the failed write"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn returning_to_the_last_written_config_reloads_caddy_after_a_failed_caddyfile_write() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    assert!(next_load(&mut load_rx).await.contains("10.210.1.2:80"));
    state.wait_for_ack_transactions(1).await;

    std::fs::remove_file(directory.join(CONFIG_FILE)).unwrap();
    std::fs::create_dir_all(directory.join(CONFIG_FILE)).unwrap();
    state.set_address(api.container_id, [10, 210, 1, 7]);
    assert!(next_load(&mut load_rx).await.contains("10.210.1.7:80"));
    state.set_address(api.container_id, [10, 210, 1, 2]);
    timeout(Duration::from_secs(5), async {
        while !load_rx.recv().await.unwrap().contains("10.210.1.2:80") {}
    })
    .await
    .expect("Caddy still serves 10.210.1.7, so the first config is loaded again");
    let published = published
        .wait_for(|published| {
            published.addresses
                == Some(BTreeMap::from([(
                    api.identity(),
                    BTreeMap::from([(api.container_id, api.address.unwrap())]),
                )]))
        })
        .await
        .unwrap()
        .clone();
    assert_eq!(published.count, 1);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_leave_out_an_https_route_caddy_has_no_certificate_for() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("secure.example.com", 8443, HttpProtocol::Https)];
    });
    let web = observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("web.example.com", 80, HttpProtocol::Http)],
    );
    state.containers.lock().unwrap().push(web.clone());
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    let loaded = next_load(&mut load_rx).await;
    assert!(
        super::site_text(&loaded, super::HTTPS, Some("secure.example.com")).is_none(),
        "{loaded}"
    );
    let tunnel = super::site_text(
        &loaded,
        &ployz_core::tunnel_origin_listener(),
        Some("secure.example.com"),
    )
    .expect("the Tunnel door's site");
    assert!(tunnel.contains("10.210.1.2:8443"), "{tunnel}");
    assert_eq!(loaded.matches("10.210.1.2:8443").count(), 1, "{loaded}");
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            published.addresses
                == Some(BTreeMap::from([(
                    web.identity(),
                    BTreeMap::from([(web.container_id, web.address.unwrap())]),
                )]))
        }),
    )
    .await
    .expect("Caddy publishes only web.example.com until secure.example.com has a certificate")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_claim_nothing_while_caddy_may_serve_a_config_written_without_its_admin() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let admin_up = Arc::new(AtomicBool::new(true));
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        {
            let admin_up = Arc::clone(&admin_up);
            move || std::future::ready(Ok(admin_up.load(Ordering::SeqCst).then(|| admin.clone())))
        },
    ));
    assert!(next_load(&mut load_rx).await.contains("10.210.1.2:80"));
    state.wait_for_ack_transactions(1).await;

    admin_up.store(false, Ordering::SeqCst);
    state.set_address(api.container_id, [10, 210, 1, 7]);
    wait_for_caddyfile(&caddyfile, "10.210.1.7:80").await;
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.is_none()),
    )
    .await
    .expect("Caddy serves 10.210.1.2 until it restarts from the file that routes 10.210.1.7")
    .unwrap();
    state.set_address(api.container_id, [10, 210, 1, 2]);
    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    settle().await;
    assert_eq!(
        published.borrow().addresses,
        None,
        "a Caddy that restarted from the last file still routes 10.210.1.7"
    );
    state.set_address(api.container_id, [10, 210, 1, 7]);
    wait_for_caddyfile(&caddyfile, "10.210.1.7:80").await;

    admin_up.store(true, Ordering::SeqCst);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    assert!(next_load(&mut load_rx).await.contains("10.210.1.7:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            published.addresses
                == Some(BTreeMap::from([(
                    api.identity(),
                    BTreeMap::from([(api.container_id, ContainerAddress([10, 210, 1, 7].into()))]),
                )]))
        }),
    )
    .await
    .expect("Caddy loaded 10.210.1.7, so it is recorded")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_claim_nothing_after_a_failed_write_without_the_admin() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let admin_up = Arc::new(AtomicBool::new(true));
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        {
            let admin_up = Arc::clone(&admin_up);
            move || std::future::ready(Ok(admin_up.load(Ordering::SeqCst).then(|| admin.clone())))
        },
    ));
    assert!(next_load(&mut load_rx).await.contains("10.210.1.2:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.is_some()),
    )
    .await
    .unwrap()
    .unwrap();

    admin_up.store(false, Ordering::SeqCst);
    std::fs::remove_file(&caddyfile).unwrap();
    std::fs::create_dir_all(&caddyfile).unwrap();
    state.set_address(api.container_id, [10, 210, 1, 7]);
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.is_none()),
    )
    .await
    .expect("a failed write may still have replaced the file Caddy restarts from")
    .unwrap();
    std::fs::remove_dir(&caddyfile).unwrap();
    state.set_address(api.container_id, [10, 210, 1, 2]);
    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    settle().await;
    assert_eq!(
        published.borrow().addresses,
        None,
        "this rewrite went without the admin, so a running Caddy may still serve its last load"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_are_empty_on_a_machine_that_takes_no_ingress() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state
        .machine
        .lock()
        .unwrap()
        .as_mut()
        .expect("watch fixture has a Machine row")
        .accepts_ingress = false;
    state.containers.lock().unwrap().remove(1);
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses == Some(BTreeMap::new())),
    )
    .await
    .expect("no Caddy runs here, so this Machine routes nothing")
    .unwrap();
    assert_eq!(
        crate::ingress::caddy::read_closed(&caddyfile),
        crate::ingress::caddy::Closed::Yes
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_claim_nothing_without_the_admin_on_a_machine_that_takes_ingress() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.containers.lock().unwrap().remove(1);
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    state.wait_for_ack_transactions(1).await;
    settle().await;
    assert_eq!(
        published.borrow().addresses,
        None,
        "a Caddy this Machine has not observed yet may already serve the file"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_are_empty_while_the_ingress_container_is_stopped() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state
        .containers
        .lock()
        .unwrap()
        .get_mut(1)
        .expect("watch fixture has an ingress container")
        .try_update(|parts| parts.runtime = ContainerRuntimeObservation::Exited { code: 0 })
        .unwrap();
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses == Some(BTreeMap::new())),
    )
    .await
    .expect("a stopped Caddy serves nothing, so status has nothing to warn about")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_are_empty_once_a_loaded_caddy_stops() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let admin_up = Arc::new(AtomicBool::new(true));
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        {
            let admin_up = Arc::clone(&admin_up);
            move || std::future::ready(Ok(admin_up.load(Ordering::SeqCst).then(|| admin.clone())))
        },
    ));
    assert!(next_load(&mut load_rx).await.contains("10.210.1.2:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            published
                .addresses
                .as_ref()
                .is_some_and(|addresses| !addresses.is_empty())
        }),
    )
    .await
    .unwrap()
    .unwrap();

    admin_up.store(false, Ordering::SeqCst);
    state
        .containers
        .lock()
        .unwrap()
        .get_mut(1)
        .expect("watch fixture has an ingress container")
        .try_update(|parts| parts.runtime = ContainerRuntimeObservation::Exited { code: 0 })
        .unwrap();
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses == Some(BTreeMap::new())),
    )
    .await
    .expect("the Caddy that loaded these routes stopped, so it serves nothing")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_are_empty_once_ingress_is_turned_off_and_its_caddy_removed() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));
    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;

    state
        .machine
        .lock()
        .unwrap()
        .as_mut()
        .expect("watch fixture has a Machine row")
        .accepts_ingress = false;
    state.containers.lock().unwrap().remove(1);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses == Some(BTreeMap::new())),
    )
    .await
    .expect("this Machine no longer takes ingress and runs no Caddy, so it routes nothing")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

/// The Machine's own row is a subscribed table, so turning the role off reaches Caddy at the
/// next quiet window and not at the next refresh tick.
#[tokio::test]
async fn turning_ingress_off_reaches_caddy_on_the_machine_change_alone() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));
    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;

    state
        .machine
        .lock()
        .unwrap()
        .as_mut()
        .expect("watch fixture has a Machine row")
        .accepts_ingress = false;
    state.containers.lock().unwrap().remove(1);
    state.send_machines(b"{\"change\":[\"update\",1,[],1]}\n");
    timeout(
        Duration::from_secs(2),
        published.wait_for(|published| published.addresses == Some(BTreeMap::new())),
    )
    .await
    .expect("a Machine row change woke no pass before the refresh tick")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

/// A change every 20ms never leaves a 50ms quiet window, so only the limit lets a pass run.
#[tokio::test]
async fn a_steady_stream_of_changes_cannot_starve_the_pass() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));
    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;

    let writing = state.clone();
    let writer = tokio::spawn(async move {
        loop {
            writing.send(b"{\"change\":[\"update\",1,[],1]}\n");
            // real-wait: a steady stream of changes is real time against the debounce limit
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    state.replace(observation(
        2,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    ));
    timeout(
        Duration::from_secs(4),
        wait_for_caddyfile(&caddyfile, "10.210.1.3:80"),
    )
    .await
    .expect("a steady stream of changes starved the pass");

    writer.abort();
    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_claim_nothing_while_this_machine_has_no_row() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    *state.machine.lock().unwrap() = None;
    state.containers.lock().unwrap().remove(1);
    let caddyfile = directory.join(CONFIG_FILE);
    let (route_publishes, published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    wait_for_caddyfile(&caddyfile, "10.210.1.2:80").await;
    state.wait_for_ack_transactions(1).await;
    settle().await;
    assert_eq!(
        published.borrow().addresses,
        None,
        "without its row this Machine can't tell that it takes no ingress"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_claim_nothing_once_a_new_caddy_replaces_the_one_that_loaded_them() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut loads) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let caddyfile = directory.join(CONFIG_FILE);
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    assert!(next_load(&mut loads).await.contains("10.210.1.2:80"));
    state.wait_for_ack_transactions(1).await;
    let first = std::fs::read_to_string(&caddyfile).unwrap();

    std::fs::create_dir(caddyfile.with_extension("tmp")).unwrap();
    state.set_address(api.container_id, [10, 210, 1, 7]);
    assert!(next_load(&mut loads).await.contains("10.210.1.7:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            published.addresses.as_ref().is_some_and(|addresses| {
                addresses
                    .get(&api.identity())
                    .and_then(|copies| copies.get(&api.container_id))
                    == Some(&ContainerAddress([10, 210, 1, 7].into()))
            })
        }),
    )
    .await
    .expect("the running Caddy loaded 10.210.1.7")
    .unwrap();
    assert_eq!(std::fs::read_to_string(&caddyfile).unwrap(), first);

    std::fs::remove_dir_all(directory.join("certs")).unwrap();
    std::fs::write(directory.join("certs"), b"blocks certificate preparation").unwrap();
    *state
        .containers
        .lock()
        .unwrap()
        .get_mut(1)
        .expect("watch fixture has an ingress container") =
        reserved(observation(10, &machine.id, "ingress", None, Vec::new()));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.is_none()),
    )
    .await
    .expect("the new Caddy started from a file holding 10.210.1.2, so the record claims nothing")
    .unwrap();
    assert!(
        loads.try_recv().is_err(),
        "the new Caddy has loaded nothing"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_stand_while_the_caddy_that_loaded_them_refuses_a_new_load() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut loads) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    assert!(next_load(&mut loads).await.contains("10.210.1.2:80"));
    state.wait_for_ack_transactions(1).await;
    let id = api.identity();
    let copy = api.container_id;
    let routes_api_at = move |published: &crate::ingress::PublishedRoutes| {
        published.addresses.as_ref().is_some_and(|addresses| {
            addresses.get(&id).and_then(|copies| copies.get(&copy))
                == Some(&ContainerAddress([10, 210, 1, 2].into()))
        })
    };
    timeout(
        Duration::from_secs(5),
        published.wait_for(routes_api_at.clone()),
    )
    .await
    .expect("the running Caddy loaded 10.210.1.2")
    .unwrap();

    std::fs::remove_dir_all(directory.join("certs")).unwrap();
    std::fs::write(directory.join("certs"), b"blocks certificate preparation").unwrap();
    let queries = state.container_queries();
    state.set_address(api.container_id, [10, 210, 1, 7]);
    // The retry's query follows the refused pass's publish.
    state.wait_for_container_queries(queries + 2).await;
    assert!(
        loads.try_recv().is_err(),
        "the new config never reached Caddy"
    );
    assert!(
        routes_api_at(&published.borrow()),
        "the Caddy that loaded 10.210.1.2 still runs and still serves it"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

const CHALLENGE: &str = r#"{"challenge_token":"LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0","challenge_response":"LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}"#;

#[tokio::test]
async fn caddy_refusing_an_unrouted_hostname_s_certificate_still_applies_every_route() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("good.example.com", 8443, HttpProtocol::Https)];
    });
    // No Service publishes gone.example.com any more; its row still holds material.
    state.write_certificates(&[
        ("gone.example.com", material_body("gone.example.com")),
        ("good.example.com", material_body("good.example.com")),
    ]);
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = RefusingAdmin {
        refused: r#""sni":["gone.example.com"]"#,
        loads: load_tx,
        running: Arc::default(),
    };
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    let loaded = timeout(Duration::from_secs(5), async {
        loop {
            let loaded = load_rx.recv().await.unwrap();
            if loaded.contains(r#""sni":["good.example.com"]"#) {
                return loaded;
            }
        }
    })
    .await
    .expect("an unrouted hostname's refused certificate blocked every route");
    assert!(
        !loaded.contains(r#""sni":["gone.example.com"]"#),
        "{loaded}"
    );
    let caddyfile = wait_for_caddyfile(
        &directory.join(CONFIG_FILE),
        r#""sni":["good.example.com"]"#,
    )
    .await;
    assert!(
        caddyfile.contains(r#""sni":["good.example.com"]"#),
        "{caddyfile}"
    );
    assert!(
        !caddyfile.contains(r#""sni":["gone.example.com"]"#),
        "{caddyfile}"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn caddy_refusing_one_certificate_still_applies_every_other_route() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("good.example.com", 8443, HttpProtocol::Https)];
    });
    state.containers.lock().unwrap().push(observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("bad.example.com", 8443, HttpProtocol::Https)],
    ));
    state.write_certificates(&[
        ("bad.example.com", material_body("bad.example.com")),
        ("good.example.com", material_body("good.example.com")),
    ]);
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = RefusingAdmin {
        refused: r#""sni":["bad.example.com"]"#,
        loads: load_tx,
        running: Arc::default(),
    };
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    let loaded = timeout(Duration::from_secs(5), async {
        loop {
            let loaded = load_rx.recv().await.unwrap();
            if loaded.contains(r#""sni":["good.example.com"]"#) {
                return loaded;
            }
        }
    })
    .await
    .expect("one refused certificate blocked every other route");
    assert!(!loaded.contains(r#""sni":["bad.example.com"]"#), "{loaded}");
    let caddyfile = wait_for_caddyfile(
        &directory.join(CONFIG_FILE),
        r#""sni":["good.example.com"]"#,
    )
    .await;
    assert!(
        caddyfile.contains(r#""sni":["good.example.com"]"#),
        "{caddyfile}"
    );
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            published
                .addresses
                .as_ref()
                .is_some_and(|addresses| addresses.contains_key(&api.identity()))
        }),
    )
    .await
    .expect("the route beside the refused certificate was not claimed")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn an_undecodable_certificate_row_does_not_block_other_routes() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("good.example.com", 8443, HttpProtocol::Https)];
    });
    state.write_certificates(&[
        ("Not A Hostname", "{}".to_owned()),
        ("example.org", "not json".to_owned()),
        ("good.example.com", material_body("good.example.com")),
    ]);
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    let loaded = next_load(&mut load_rx).await;
    assert!(loaded.contains(r#""sni":["good.example.com"]"#), "{loaded}");

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_write_without_an_admin_pins_only_certificates_caddy_loaded() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("good.example.com", 8443, HttpProtocol::Https)];
    });
    let web = observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("bad.example.com", 8443, HttpProtocol::Https)],
    );
    state.containers.lock().unwrap().push(web);
    // new.example.com's row arrives only once the admin is down, so Caddy never loaded it.
    let loaded_rows = [
        ("bad.example.com", material_body("bad.example.com")),
        ("good.example.com", material_body("good.example.com")),
    ];
    state.write_certificates(&loaded_rows);
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = RefusingAdmin {
        refused: r#""sni":["bad.example.com"]"#,
        loads: load_tx,
        running: Arc::default(),
    };
    let admin_up = Arc::new(AtomicBool::new(true));
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        {
            let admin_up = Arc::clone(&admin_up);
            move || std::future::ready(Ok(admin_up.load(Ordering::SeqCst).then(|| admin.clone())))
        },
    ));
    wait_for_caddyfile(&caddyfile, r#""sni":["good.example.com"]"#).await;
    while load_rx.try_recv().is_ok() {}

    admin_up.store(false, Ordering::SeqCst);
    let [bad, good] = loaded_rows;
    state.write_certificates(&[
        bad,
        good,
        ("new.example.com", material_body("new.example.com")),
    ]);
    state.containers.lock().unwrap().push(observation(
        5,
        &machine.id,
        "new",
        Some([10, 210, 1, 6]),
        vec![
            ingress("new.example.com", 8443, HttpProtocol::Https),
            ingress("plain.example.com", 80, HttpProtocol::Http),
        ],
    ));
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");

    let written = wait_for_caddyfile(&caddyfile, "10.210.1.6:80").await;
    assert!(
        written.contains(r#""sni":["good.example.com"]"#),
        "{written}"
    );
    assert!(
        !written.contains(r#""sni":["bad.example.com"]"#),
        "{written}"
    );
    assert!(
        !written.contains(r#""sni":["new.example.com"]"#),
        "{written}"
    );
    assert!(load_rx.try_recv().is_err());

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_restart_beside_a_refused_certificate_never_drops_what_caddy_serves() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("good.example.com", 8443, HttpProtocol::Https)];
    });
    state.containers.lock().unwrap().push(observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("bad.example.com", 8443, HttpProtocol::Https)],
    ));
    let good = material("good.example.com");
    let stem = crate::ingress::certificates::certificate_file_stem(
        &ployz_core::IngressHost::parse("good.example.com").unwrap(),
        &good,
    );
    state.write_certificates(&[
        ("bad.example.com", material_body("bad.example.com")),
        (
            "good.example.com",
            CertificateRow::from_parts(Some((good, ployz_core::ClusterRoute::Direct)), None)
                .encode()
                .unwrap(),
        ),
    ]);
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = RefusingAdmin {
        refused: r#""sni":["bad.example.com"]"#,
        loads: load_tx,
        running: Arc::new(Mutex::new(
            json!({"apps": {"tls": {"certificates": {"load_files": [{
                "certificate": format!("/config/caddy/certs/{stem}.crt"),
                "key": format!("/config/caddy/certs/{stem}.key"),
            }]}}}})
            .to_string(),
        )),
    };
    let caddyfile = directory.join(CONFIG_FILE);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    wait_for_caddyfile(&caddyfile, r#""sni":["good.example.com"]"#).await;
    let mut loads = 0;
    while let Ok(loaded) = load_rx.try_recv() {
        assert!(loaded.contains(r#""sni":["good.example.com"]"#), "{loaded}");
        loads += 1;
    }
    assert!(loads > 0);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn routed_addresses_follow_a_probe_load_when_the_next_apply_fails() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = FailingAfter {
        inner: RefusingAdmin {
            refused: r#""sni":["bad.example.com"]"#,
            loads: load_tx,
            running: Arc::default(),
        },
        loads_left: Arc::new(AtomicUsize::new(2)),
    };
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    let first = BTreeMap::from([(
        api.identity(),
        BTreeMap::from([(api.container_id, api.address.unwrap())]),
    )]);
    assert!(next_load(&mut load_rx).await.contains("10.210.1.2:80"));
    published
        .wait_for(|published| published.addresses.as_ref() == Some(&first))
        .await
        .unwrap();

    state.write_certificates(&[("bad.example.com", material_body("bad.example.com"))]);
    state.containers.lock().unwrap().push(observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("bad.example.com", 8443, HttpProtocol::Https)],
    ));
    state.set_address(api.container_id, [10, 210, 1, 7]);
    assert!(next_load(&mut load_rx).await.contains("10.210.1.7:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.as_ref() != Some(&first)),
    )
    .await
    .expect("the probe loaded 10.210.1.7, yet a failed apply still claims 10.210.1.2")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_refused_load_claims_nothing_once_the_same_caddy_failed_to_write_its_caddyfile() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut loads) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let caddyfile = directory.join(CONFIG_FILE);
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    assert!(next_load(&mut loads).await.contains("10.210.1.2:80"));
    state.wait_for_ack_transactions(1).await;
    let first = std::fs::read_to_string(&caddyfile).unwrap();

    std::fs::create_dir(caddyfile.with_extension("tmp")).unwrap();
    state.set_address(api.container_id, [10, 210, 1, 7]);
    assert!(next_load(&mut loads).await.contains("10.210.1.7:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            published.addresses.as_ref().is_some_and(|addresses| {
                addresses
                    .get(&api.identity())
                    .and_then(|copies| copies.get(&api.container_id))
                    == Some(&ContainerAddress([10, 210, 1, 7].into()))
            })
        }),
    )
    .await
    .expect("the running Caddy loaded 10.210.1.7")
    .unwrap();
    assert_eq!(std::fs::read_to_string(&caddyfile).unwrap(), first);

    // The same Caddy stays newest, so a restart in place would serve the file above.
    let queries = state.container_queries();
    std::fs::remove_dir_all(directory.join("certs")).unwrap();
    std::fs::write(directory.join("certs"), b"blocks certificate preparation").unwrap();
    state.wait_for_container_queries(queries + 2).await;
    assert_eq!(
        published.borrow().addresses,
        None,
        "the Caddyfile still holds 10.210.1.2, so a refused load claims nothing"
    );
    assert_eq!(std::fs::read_to_string(&caddyfile).unwrap(), first);

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

/// Fails every store query once a probe asks Caddy which certificates it loaded.
#[derive(Clone)]
struct FailingReadsAfterProbe {
    inner: RefusingAdmin,
    fail_queries: Arc<AtomicBool>,
}

impl CaddyAdmin for FailingReadsAfterProbe {
    async fn load(&self, caddyfile: &str) -> Result<(), CaddyError> {
        self.inner.load(caddyfile).await
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        self.fail_queries.store(true, Ordering::SeqCst);
        self.inner.loaded_certificates().await
    }

    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        self.inner.marker().await
    }
}

#[tokio::test]
async fn a_refused_probe_withdraws_the_claim_before_the_next_read() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut loads) = mpsc::unbounded_channel();
    let admin = FailingReadsAfterProbe {
        inner: RefusingAdmin {
            refused: r#""sni":["bad.example.com"]"#,
            loads: load_tx,
            running: Arc::default(),
        },
        fail_queries: state.fail_queries.clone(),
    };
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    let first = BTreeMap::from([(
        api.identity(),
        BTreeMap::from([(api.container_id, api.address.unwrap())]),
    )]);
    assert!(next_load(&mut loads).await.contains("10.210.1.2:80"));
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| published.addresses.as_ref() == Some(&first)),
    )
    .await
    .expect("the first load is claimed")
    .unwrap();

    state.write_certificates(&[("bad.example.com", material_body("bad.example.com"))]);
    state.containers.lock().unwrap().push(observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("bad.example.com", 8443, HttpProtocol::Https)],
    ));
    state.set_address(api.container_id, [10, 210, 1, 7]);
    let probe = next_load(&mut loads).await;
    assert!(probe.contains("10.210.1.7:80") && !probe.contains(r#""sni":["bad.example.com"]"#));
    let queries = state.container_queries();
    state.wait_for_container_queries(queries + 1).await;
    assert_eq!(
        published.borrow().addresses,
        None,
        "Caddy serves the probe's 10.210.1.7, and the read after it failed"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn certificates_caddy_loaded_before_a_failed_caddyfile_write_survive_an_admin_outage() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.mutate(|parts| {
        parts.resolved_spec.ports = vec![ingress("good.example.com", 8443, HttpProtocol::Https)];
    });
    state.write_certificates(&[("good.example.com", material_body("good.example.com"))]);
    let caddyfile = directory.join(CONFIG_FILE);
    std::fs::create_dir_all(&caddyfile).unwrap();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let admin_up = Arc::new(AtomicBool::new(true));
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        caddyfile.clone(),
        tokio::sync::watch::channel(Default::default()).0,
        shutdown.clone(),
        {
            let admin_up = Arc::clone(&admin_up);
            move || std::future::ready(Ok(admin_up.load(Ordering::SeqCst).then(|| admin.clone())))
        },
    ));
    let loaded = next_load(&mut load_rx).await;
    assert!(loaded.contains(r#""sni":["good.example.com"]"#), "{loaded}");

    admin_up.store(false, Ordering::SeqCst);
    std::fs::remove_dir(&caddyfile).unwrap();
    let written = wait_for_caddyfile(&caddyfile, "").await;
    assert!(
        written.contains(r#""sni":["good.example.com"]"#),
        "{written}"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

fn material(hostname: &str) -> CertificateMaterial {
    let pair = rcgen::generate_simple_self_signed([hostname.to_owned()]).unwrap();
    CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem()).unwrap()
}

fn material_body(hostname: &str) -> String {
    CertificateRow::from_parts(
        Some((material(hostname), ployz_core::ClusterRoute::Direct)),
        None,
    )
    .encode()
    .unwrap()
}

fn no_down() -> std::future::Ready<Result<BTreeSet<MachineId>, CorrosionError>> {
    std::future::ready(Ok(BTreeSet::new()))
}

fn ack(machine: &Machine, routed: &[&ContainerObservation]) -> Vec<Value> {
    let mut ids: Vec<_> = routed
        .iter()
        .map(|container| container.container_id)
        .collect();
    ids.sort_unstable();
    vec![
        json!(machine.id),
        json!("app/api"),
        json!(serde_json::to_string(&ids).unwrap()),
    ]
}

async fn next_load(loads: &mut mpsc::UnboundedReceiver<String>) -> String {
    timeout(Duration::from_secs(2), loads.recv())
        .await
        .expect("Caddy was not loaded")
        .unwrap()
}

struct WatcherFixture {
    machine: Machine,
    state: WatchState,
    address: SocketAddr,
    server: JoinHandle<()>,
    directory: PathBuf,
}

async fn watcher_fixture() -> WatcherFixture {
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
    let state = WatchState {
        containers: Arc::new(Mutex::new(vec![
            observation(
                1,
                &machine.id,
                "api",
                Some([10, 210, 1, 2]),
                vec![ingress("example.com", 80, HttpProtocol::Http)],
            ),
            reserved(observation(9, &machine.id, "ingress", None, Vec::new())),
        ])),
        container_opens: Arc::new(AtomicUsize::new(0)),
        recorded: Arc::new(watch::Sender::new(())),
        stall_container: Arc::new(AtomicBool::new(false)),
        container_subscriptions: Arc::new(Mutex::new(Vec::new())),
        certificate_subscriptions: Arc::new(Mutex::new(Vec::new())),
        machine_subscriptions: Arc::new(Mutex::new(Vec::new())),
        kept_subscriptions: Arc::new(Mutex::new(Vec::new())),
        certificates: Arc::new(Mutex::new(Vec::new())),
        statements: Arc::new(Mutex::new(Vec::new())),
        transactions: Arc::new(Mutex::new(Vec::new())),
        lose_next_transaction_response: Arc::new(AtomicBool::new(false)),
        fail_queries: Arc::new(AtomicBool::new(false)),
        machine: Arc::new(Mutex::new(Some(machine.clone()))),
        proxy: Arc::new(Mutex::new(None)),
        config_file: Arc::new(Mutex::new(None)),
        at_disable: Arc::new(Mutex::new(None)),
        own_rows: Arc::new(Mutex::new(Vec::new())),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_state = state.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/queries", post(query))
                .route("/v1/subscriptions", post(subscribe))
                .route("/v1/transactions", post(transact))
                .with_state(server_state),
        )
        .await
        .unwrap();
    });
    let directory =
        std::env::temp_dir().join(format!("ployz-caddy-watch-test-{}", MachineId::random()));
    WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    }
}

/// Refuses any config that serves `refused`, as Caddy refuses a certificate it can't load.
#[derive(Clone)]
struct RefusingAdmin {
    refused: &'static str,
    loads: mpsc::UnboundedSender<String>,
    running: Arc<Mutex<String>>,
}

impl CaddyAdmin for RefusingAdmin {
    async fn load(&self, caddyfile: &str) -> Result<(), CaddyError> {
        if caddyfile.contains(self.refused) {
            return Err(CaddyError::Admin(
                "loading certificates: x509: negative serial number".into(),
            ));
        }
        *self.running.lock().unwrap() = caddyfile.to_owned();
        self.loads.send(caddyfile.to_owned()).unwrap();
        Ok(())
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        let running = self.running.lock().unwrap().clone();
        Ok(if running.is_empty() {
            BTreeSet::new()
        } else {
            super::pinned_stems(&running)
        })
    }

    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        Ok(Marker::of(&self.running.lock().unwrap()))
    }
}

/// Fails every load `inner` would accept once `loads_left` loads have succeeded.
#[derive(Clone)]
struct FailingAfter {
    inner: RefusingAdmin,
    loads_left: Arc<AtomicUsize>,
}

impl CaddyAdmin for FailingAfter {
    async fn load(&self, caddyfile: &str) -> Result<(), CaddyError> {
        if !caddyfile.contains(self.inner.refused)
            && self
                .loads_left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_err()
        {
            return Err(CaddyError::Io(std::io::Error::other("admin socket closed")));
        }
        self.inner.load(caddyfile).await
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        self.inner.loaded_certificates().await
    }

    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        self.inner.marker().await
    }
}

#[derive(Clone)]
struct TestAdmin {
    loads: mpsc::UnboundedSender<String>,
    running: Arc<Mutex<Option<Marker>>>,
}

impl TestAdmin {
    fn new(loads: mpsc::UnboundedSender<String>) -> Self {
        Self {
            loads,
            running: Arc::default(),
        }
    }
}

impl CaddyAdmin for TestAdmin {
    async fn load(&self, config: &str) -> Result<(), CaddyError> {
        *self.running.lock().unwrap() = Marker::of(config);
        self.loads.send(config.to_owned()).unwrap();
        Ok(())
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        Ok(BTreeSet::new())
    }

    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        Ok(self.running.lock().unwrap().clone())
    }
}

#[derive(Clone)]
struct RetryAdmin {
    attempts: Arc<watch::Sender<usize>>,
    loads: mpsc::UnboundedSender<()>,
    /// Holds a successful load from returning until notified.
    release: Option<Arc<tokio::sync::Notify>>,
    running: Arc<Mutex<Option<Marker>>>,
}

impl CaddyAdmin for RetryAdmin {
    async fn load(&self, json: &str) -> Result<(), CaddyError> {
        let mut first = false;
        self.attempts.send_modify(|attempts| {
            first = *attempts == 0;
            *attempts += 1;
        });
        if first {
            return Err(CaddyError::Admin("temporary load failure".into()));
        }
        *self.running.lock().unwrap() = Marker::of(json);
        self.loads.send(()).unwrap();
        if let Some(release) = &self.release {
            release.notified().await;
        }
        Ok(())
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        Ok(BTreeSet::new())
    }
    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        Ok(self.running.lock().unwrap().clone())
    }
}

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

type AtDisable = (String, Vec<String>);

#[derive(Clone)]
struct WatchState {
    containers: Arc<Mutex<Vec<ContainerObservation>>>,
    container_opens: Arc<AtomicUsize>,
    /// Bumped after the fake records a statement or opens a subscription.
    recorded: Arc<watch::Sender<()>>,
    stall_container: Arc<AtomicBool>,
    container_subscriptions: Arc<Mutex<Vec<mpsc::UnboundedSender<Bytes>>>>,
    certificate_subscriptions: Arc<Mutex<Vec<mpsc::UnboundedSender<Bytes>>>>,
    machine_subscriptions: Arc<Mutex<Vec<mpsc::UnboundedSender<Bytes>>>>,
    kept_subscriptions: Arc<Mutex<Vec<mpsc::UnboundedSender<Bytes>>>>,
    certificates: Arc<Mutex<Vec<(String, String)>>>,
    statements: Arc<Mutex<Vec<(Sent, String)>>>,
    transactions: Arc<Mutex<Vec<Vec<Statement>>>>,
    lose_next_transaction_response: Arc<AtomicBool>,
    fail_queries: Arc<AtomicBool>,
    machine: Arc<Mutex<Option<Machine>>>,
    proxy: Arc<Mutex<Option<String>>>,
    config_file: Arc<Mutex<Option<PathBuf>>>,
    at_disable: Arc<Mutex<Option<AtDisable>>>,
    own_rows: Arc<Mutex<Vec<String>>>,
}

impl WatchState {
    fn replace(&self, container: ContainerObservation) {
        *self
            .containers
            .lock()
            .unwrap()
            .first_mut()
            .expect("watch fixture has an API container") = container;
    }

    fn api_container(&self) -> ContainerObservation {
        self.containers
            .lock()
            .unwrap()
            .first()
            .expect("watch fixture has an API container")
            .clone()
    }

    fn mutate(&self, mutate: impl FnOnce(&mut ployz_core::ContainerObservationParts)) {
        self.containers
            .lock()
            .unwrap()
            .first_mut()
            .expect("watch fixture has an API container")
            .try_update(mutate)
            .unwrap();
    }

    fn replace_ingress_id(&self, container_id: ContainerId) {
        self.containers
            .lock()
            .unwrap()
            .get_mut(1)
            .expect("watch fixture has an ingress container")
            .try_update(|parts| parts.container_id = container_id)
            .unwrap();
    }

    fn send(&self, event: &'static [u8]) {
        self.container_subscriptions
            .lock()
            .unwrap()
            .retain(|subscription| subscription.send(Bytes::from_static(event)).is_ok());
    }

    fn set_rotation(&self, container_id: ContainerId, rotation: CopyRotation) {
        self.containers
            .lock()
            .unwrap()
            .iter_mut()
            .find(|container| container.container_id == container_id)
            .expect("watch fixture has the Container")
            .try_update(|parts| parts.rotation = Some(rotation))
            .unwrap();
        self.send(b"{\"change\":[\"update\",1,[],1]}\n");
    }

    fn set_address(&self, container_id: ContainerId, address: [u8; 4]) {
        self.containers
            .lock()
            .unwrap()
            .iter_mut()
            .find(|container| container.container_id == container_id)
            .expect("watch fixture has the Container")
            .try_update(|parts| parts.address = Some(ContainerAddress(address.into())))
            .unwrap();
        self.send(b"{\"change\":[\"update\",1,[],1]}\n");
    }

    fn write_certificate(&self, hostname: &str, body: &str) {
        *self.certificates.lock().unwrap() = vec![(hostname.to_owned(), body.to_owned())];
        self.send_certificates(b"{\"change\":[\"update\",1,[],1]}\n");
    }

    fn container_queries(&self) -> usize {
        self.statements
            .lock()
            .unwrap()
            .iter()
            .filter(|(kind, sql)| *kind == Sent::Query && sql.contains("FROM containers"))
            .count()
    }

    fn ack_transactions(&self) -> usize {
        self.transactions.lock().unwrap().len()
    }

    fn last_acks(&self) -> Vec<Vec<Value>> {
        self.transactions
            .lock()
            .unwrap()
            .last()
            .expect("an ack transaction was written")
            .iter()
            .map(|statement| {
                assert!(
                    statement.query.contains("ingress_routes"),
                    "{}",
                    statement.query
                );
                statement.params.clone()
            })
            .collect()
    }

    async fn wait_until(&self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let mut recorded = self.recorded.subscribe();
        timeout(Duration::from_secs(5), recorded.wait_for(|()| done(self)))
            .await
            .unwrap_or_else(|_| panic!("{what}"))
            .unwrap();
    }

    async fn wait_for_container_queries(&self, count: usize) {
        self.wait_until(
            &format!("container query {count} was never sent"),
            |state| state.container_queries() >= count,
        )
        .await;
    }

    async fn wait_for_ack_transactions(&self, count: usize) {
        self.wait_until(
            &format!("ack transaction {count} was never written"),
            |state| state.ack_transactions() >= count,
        )
        .await;
    }

    fn write_certificates(&self, rows: &[(&str, String)]) {
        *self.certificates.lock().unwrap() = rows
            .iter()
            .map(|(hostname, body)| ((*hostname).to_owned(), body.clone()))
            .collect();
        self.send_certificates(b"{\"change\":[\"update\",1,[],1]}\n");
    }

    fn send_machines(&self, event: &'static [u8]) {
        self.machine_subscriptions
            .lock()
            .unwrap()
            .retain(|subscription| subscription.send(Bytes::from_static(event)).is_ok());
    }

    fn send_certificates(&self, event: &'static [u8]) {
        self.certificate_subscriptions
            .lock()
            .unwrap()
            .retain(|subscription| subscription.send(Bytes::from_static(event)).is_ok());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Sent {
    Query,
    Subscription,
    Transaction,
}

#[derive(Clone, Deserialize)]
struct Statement {
    query: String,
    params: Vec<Value>,
}

async fn query(State(state): State<WatchState>, body: Bytes) -> Response {
    let statement: Statement = serde_json::from_slice(&body).unwrap();
    let fail = state.fail_queries.load(Ordering::SeqCst);
    state
        .statements
        .lock()
        .unwrap()
        .push((Sent::Query, statement.query.clone()));
    state.recorded.send_replace(());
    if fail {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if statement.query == "SELECT id, machine_id, container FROM containers ORDER BY id" {
        let containers = state.containers.lock().unwrap();
        events(
            &["id", "machine_id", "container"],
            containers.iter().map(|container| {
                vec![
                    json!(container.container_id),
                    json!(container.machine_id),
                    json!(serde_json::to_string(container).unwrap()),
                ]
            }),
        )
    } else if statement.query == "SELECT info FROM machines WHERE id = ?" {
        let machine = state.machine.lock().unwrap();
        events(
            &["info"],
            machine
                .iter()
                .map(|machine| vec![json!(serde_json::to_string(machine).unwrap())]),
        )
    } else if statement.query == "SELECT key AS name FROM cluster WHERE key LIKE ?" {
        events(&["name"], std::iter::empty::<Vec<Value>>())
    } else if statement.query == "SELECT value FROM cluster WHERE key = ?" {
        let proxy = state.proxy.lock().unwrap();
        events(&["value"], proxy.iter().map(|row| vec![json!(row)]))
    } else if statement.query == "SELECT id, info FROM machines ORDER BY name" {
        let machine = state.machine.lock().unwrap();
        events(
            &["id", "info"],
            machine.iter().map(|machine| {
                vec![
                    json!(machine.id),
                    json!(serde_json::to_string(machine).unwrap()),
                ]
            }),
        )
    } else if statement.query == "SELECT service_id FROM ingress_routes WHERE machine_id = ?" {
        let services = state.own_rows.lock().unwrap();
        events(
            &["service_id"],
            services.iter().map(|service| vec![json!(service)]),
        )
    } else if statement.query == "SELECT hostname, body FROM certificates ORDER BY hostname" {
        let certificates = state.certificates.lock().unwrap();
        events(
            &["hostname", "body"],
            certificates
                .iter()
                .map(|(hostname, body)| vec![json!(hostname), json!(body)]),
        )
    } else {
        panic!("unexpected query {}", statement.query);
    }
    .into_response()
}

async fn subscribe(State(state): State<WatchState>, body: Bytes) -> Response {
    let statement: Statement = serde_json::from_slice(&body).unwrap();
    state
        .statements
        .lock()
        .unwrap()
        .push((Sent::Subscription, statement.query.clone()));
    let (columns, subscriptions, stall) =
        if statement.query == "SELECT id, machine_id, container FROM containers" {
            state.container_opens.fetch_add(1, Ordering::SeqCst);
            (
                &["id", "machine_id", "container"][..],
                &state.container_subscriptions,
                state.stall_container.load(Ordering::SeqCst),
            )
        } else if statement.query == "SELECT hostname, body FROM certificates" {
            (
                &["hostname", "body"][..],
                &state.certificate_subscriptions,
                false,
            )
        } else if statement.query == "SELECT id, info FROM machines" {
            (&["id", "info"][..], &state.machine_subscriptions, false)
        } else if statement
            .query
            .starts_with("SELECT key AS name FROM cluster WHERE key LIKE")
        {
            (&["name"][..], &state.kept_subscriptions, false)
        } else {
            panic!("unexpected subscription {}", statement.query);
        };
    let (sender, receiver) = mpsc::unbounded_channel();
    if !stall {
        sender
            .send(Bytes::from(format!(
                "{}\n{{\"eoq\":{{\"time\":0.0}}}}\n",
                json!({ "columns": columns })
            )))
            .unwrap();
    }
    subscriptions.lock().unwrap().push(sender);
    state.recorded.send_replace(());
    Response::new(Body::from_stream(
        UnboundedReceiverStream::new(receiver).map(Ok::<_, Infallible>),
    ))
}

async fn transact(State(state): State<WatchState>, body: Bytes) -> Response {
    let statements: Vec<Statement> = serde_json::from_slice(&body).unwrap();
    state.statements.lock().unwrap().extend(
        statements
            .iter()
            .map(|statement| (Sent::Transaction, statement.query.clone())),
    );
    for statement in &statements {
        if statement.query.starts_with("INSERT INTO cluster")
            && let Some(row) = statement.params.get(1).and_then(Value::as_str)
        {
            if row.contains("\"disabled\":true")
                && let Some(path) = state.config_file.lock().unwrap().as_ref()
            {
                *state.at_disable.lock().unwrap() = Some((
                    std::fs::read_to_string(path).unwrap_or_default(),
                    statements
                        .iter()
                        .map(|statement| statement.query.clone())
                        .collect(),
                ));
            }
            *state.proxy.lock().unwrap() = Some(row.to_owned());
        }
    }
    let results = vec![json!({"rows_affected": 1, "time": 0.0}); statements.len()];
    state.transactions.lock().unwrap().push(statements);
    state.recorded.send_replace(());
    if state
        .lose_next_transaction_response
        .swap(false, Ordering::SeqCst)
    {
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    serde_json::to_vec(&json!({ "results": results, "time": 0.0 }))
        .unwrap()
        .into_response()
}

async fn wait_for_caddyfile_without(path: &Path, gone: &str) -> String {
    caddyfile_where(
        path,
        &format!("Caddyfile still contained {gone}"),
        |caddyfile| !caddyfile.contains(gone),
    )
    .await
}

async fn wait_for_caddyfile(path: &Path, expected: &str) -> String {
    caddyfile_where(
        path,
        &format!("Caddyfile never contained {expected}"),
        |caddyfile| caddyfile.contains(expected),
    )
    .await
}

async fn caddyfile_where(path: &Path, what: &str, done: impl Fn(&str) -> bool) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(caddyfile) = std::fs::read_to_string(path)
                && done(&caddyfile)
            {
                return caddyfile;
            }
            // real-wait: polls the Caddyfile on disk, which emits no write event
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"))
}

fn without_ingress(state: &WatchState, served: BTreeSet<String>) {
    let mut row = state.machine.lock().unwrap();
    let row = row.as_mut().expect("watch fixture has a Machine row");
    row.accepts_ingress = false;
    row.runtime.capabilities = served;
    state
        .containers
        .lock()
        .unwrap()
        .retain(|container| !container.is_system_ingress());
}

fn written(state: &WatchState) -> Vec<String> {
    state
        .transactions
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .map(|statement| statement.query.clone())
        .collect()
}

fn proxy_disabled(state: &WatchState) -> Option<bool> {
    let row = state.proxy.lock().unwrap().clone()?;
    serde_json::from_str::<Value>(&row).unwrap()["disabled"].as_bool()
}

#[tokio::test]
async fn a_server_without_ingress_closes_its_caddy_config_before_saying_its_proxy_is_disabled() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    without_ingress(&state, ployz_core::served_capabilities());
    let config_file = directory.join(CONFIG_FILE);
    *state.config_file.lock().unwrap() = Some(config_file.clone());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        config_file.clone(),
        watch::channel(Default::default()).0,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    state
        .wait_until("the proxy was never disabled", |state| {
            proxy_disabled(state) == Some(true)
        })
        .await;
    let (config, transaction) = state.at_disable.lock().unwrap().clone().unwrap();
    assert_eq!(
        crate::ingress::caddy::read_closed(&config_file),
        crate::ingress::caddy::Closed::Yes,
        "{config}"
    );
    assert!(!config.contains("10.210.1.2:80"), "{config}");
    assert!(
        transaction
            .iter()
            .any(|query| query == "DELETE FROM ingress_routes WHERE machine_id = ?"),
        "{transaction:?}"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_disabled_proxy_keeps_acking_its_routes_while_a_server_lacks_the_disable() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let mut older = ployz_core::served_capabilities();
    older.remove(ployz_core::INGRESS_DISABLE_CAPABILITY);
    without_ingress(&state, older);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        watch::channel(Default::default()).0,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    state.wait_for_ack_transactions(1).await;
    assert_eq!(proxy_disabled(&state), Some(true));
    let written = written(&state);
    assert!(
        !written
            .iter()
            .any(|query| query == "DELETE FROM ingress_routes WHERE machine_id = ?"),
        "{written:?}"
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_re_enabled_server_keeps_its_doors_closed_until_its_admin_loads() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    *state.proxy.lock().unwrap() = Some(r#"{"v":1,"disabled":true}"#.to_owned());
    let config_file = directory.join(CONFIG_FILE);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(&config_file, crate::ingress::caddy::closed_config(&machine)).unwrap();
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        config_file.clone(),
        watch::channel(Default::default()).0,
        shutdown.clone(),
        || std::future::ready(Ok(None::<TestAdmin>)),
    ));

    state.wait_for_ack_transactions(1).await;
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    // real-wait: proves no ack lands across the watcher's real 1 s retry
    tokio::time::sleep(Duration::from_millis(1500)).await;

    assert_eq!(proxy_disabled(&state), Some(false));
    assert_eq!(
        state.ack_transactions(),
        1,
        "a closed Caddy acked routes it doesn't serve"
    );
    assert_eq!(
        crate::ingress::caddy::read_closed(&config_file),
        crate::ingress::caddy::Closed::Yes
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_re_enabled_proxy_counts_again_before_its_first_load() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    *state.proxy.lock().unwrap() = Some(r#"{"v":1,"disabled":true}"#.to_owned());
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        watch::channel(Default::default()).0,
        shutdown.clone(),
        {
            let state = state.clone();
            move || {
                assert_ne!(
                    proxy_disabled(&state),
                    Some(true),
                    "Caddy was asked before the proxy counted again"
                );
                std::future::ready(Ok(Some(admin.clone())))
            }
        },
    ));

    let loaded = timeout(Duration::from_secs(5), load_rx.recv())
        .await
        .expect("the re-enabled proxy never loaded")
        .unwrap();
    assert!(loaded.contains("10.210.1.2:80"), "{loaded}");
    assert_eq!(proxy_disabled(&state), Some(false));

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_proxy_acks_only_services_with_a_hostname() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    state.containers.lock().unwrap().push(observation(
        2,
        &machine.id,
        "worker",
        Some([10, 210, 1, 3]),
        Vec::new(),
    ));
    state.own_rows.lock().unwrap().push("app/worker".to_owned());
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let admin = TestAdmin::new(load_tx);
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine,
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        watch::channel(Default::default()).0,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    next_load(&mut load_rx).await;
    state.wait_for_ack_transactions(1).await;
    let written = state.transactions.lock().unwrap().last().unwrap().clone();
    let services = |prefix: &str| {
        written
            .iter()
            .filter(|statement| statement.query.starts_with(prefix))
            .map(|statement| statement.params.get(1).cloned().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        services("INSERT INTO ingress_routes"),
        vec![json!("app/api")]
    );
    assert_eq!(
        services("DELETE FROM ingress_routes"),
        vec![json!("app/worker")]
    );

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

/// Holds each load, once Caddy took it, until the test adds a permit; and each probe's
/// read of Caddy's certificates the same way.
#[derive(Clone)]
struct HeldAdmin {
    inner: RefusingAdmin,
    loads: Arc<tokio::sync::Semaphore>,
    probes: Arc<tokio::sync::Semaphore>,
}

impl CaddyAdmin for HeldAdmin {
    async fn load(&self, caddyfile: &str) -> Result<(), CaddyError> {
        let loaded = self.inner.load(caddyfile).await;
        if loaded.is_ok() {
            self.loads.acquire().await.unwrap().forget();
        }
        loaded
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, CaddyError> {
        self.probes.acquire().await.unwrap().forget();
        self.inner.loaded_certificates().await
    }

    async fn marker(&self) -> Result<Option<Marker>, CaddyError> {
        self.inner.marker().await
    }
}

fn evidence_of(
    published: &crate::ingress::PublishedRoutes,
    copies: &[&ContainerObservation],
) -> Option<BTreeMap<ContainerId, ployz_core::Routed>> {
    let mut asked = BTreeMap::<_, BTreeSet<_>>::new();
    for copy in copies {
        asked
            .entry(copy.identity())
            .or_default()
            .insert(copy.container_id);
    }
    let asked = asked
        .into_iter()
        .map(|(service, copies)| (service, ployz_core::Asked::Copies(copies)))
        .collect();
    let answer = published.evidence.answer(&asked)?;
    Some(answer.into_values().flatten().collect())
}

#[tokio::test]
async fn a_proxy_knows_nothing_until_a_load_confirms_and_doubts_only_what_a_load_changes() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let held = HeldAdmin {
        inner: RefusingAdmin {
            refused: "never refused",
            loads: load_tx,
            running: Arc::default(),
        },
        loads: Arc::new(tokio::sync::Semaphore::new(0)),
        probes: Arc::new(tokio::sync::Semaphore::new(0)),
    };
    let admin = held.clone();
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));

    next_load(&mut load_rx).await;
    assert_eq!(
        evidence_of(&published.borrow(), &[&api]),
        None,
        "Caddy may still serve what an earlier daemon loaded"
    );
    held.loads.add_permits(1);
    let settled = BTreeMap::from([(api.container_id, ployz_core::Routed::In)]);
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| evidence_of(published, &[&api]) == Some(settled.clone())),
    )
    .await
    .expect("a confirmed load settles what the proxy routes")
    .unwrap();

    let second = observation(
        3,
        &machine.id,
        "api",
        Some([10, 210, 1, 3]),
        vec![ingress("example.com", 80, HttpProtocol::Http)],
    );
    state.containers.lock().unwrap().push(second.clone());
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    assert!(next_load(&mut load_rx).await.contains("10.210.1.3:80"));
    assert_eq!(
        evidence_of(&published.borrow(), &[&api, &second]),
        Some(BTreeMap::from([
            (api.container_id, ployz_core::Routed::In),
            (second.container_id, ployz_core::Routed::PossiblyIn),
        ])),
        "while the load is in doubt only the copy it adds is in doubt"
    );
    held.loads.add_permits(1);
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| {
            evidence_of(published, &[&api, &second])
                == Some(BTreeMap::from([
                    (api.container_id, ployz_core::Routed::In),
                    (second.container_id, ployz_core::Routed::In),
                ]))
        }),
    )
    .await
    .expect("the confirmed load settles both copies")
    .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn a_certificate_probe_leaves_the_proxy_unknown_until_a_load_confirms() {
    let WatcherFixture {
        machine,
        state,
        address,
        server,
        directory,
    } = watcher_fixture().await;
    let api = state.api_container();
    let (load_tx, mut load_rx) = mpsc::unbounded_channel();
    let held = HeldAdmin {
        inner: RefusingAdmin {
            refused: r#""sni":["bad.example.com"]"#,
            loads: load_tx,
            running: Arc::default(),
        },
        loads: Arc::new(tokio::sync::Semaphore::new(100)),
        probes: Arc::new(tokio::sync::Semaphore::new(0)),
    };
    let admin = held.clone();
    let (route_publishes, mut published) =
        tokio::sync::watch::channel(crate::ingress::PublishedRoutes::default());
    let shutdown = CancellationToken::new();
    let watcher = tokio::spawn(watch_caddy(
        machine.clone(),
        ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap()),
        no_down,
        directory.join(CONFIG_FILE),
        route_publishes,
        shutdown.clone(),
        move || std::future::ready(Ok(Some(admin.clone()))),
    ));
    let settled = |published: &crate::ingress::PublishedRoutes| {
        evidence_of(published, &[&api])
            == Some(BTreeMap::from([(api.container_id, ployz_core::Routed::In)]))
    };
    next_load(&mut load_rx).await;
    timeout(Duration::from_secs(5), published.wait_for(settled))
        .await
        .unwrap()
        .unwrap();

    state.containers.lock().unwrap().push(observation(
        4,
        &machine.id,
        "web",
        Some([10, 210, 1, 5]),
        vec![ingress("bad.example.com", 8443, HttpProtocol::Https)],
    ));
    state.write_certificates(&[("bad.example.com", material_body("bad.example.com"))]);
    state.send(b"{\"change\":[\"update\",1,[],1]}\n");
    timeout(
        Duration::from_secs(5),
        published.wait_for(|published| evidence_of(published, &[&api]).is_none()),
    )
    .await
    .expect("a probe loads configs the proxy doesn't track, so it answers unknown")
    .unwrap();
    held.probes.add_permits(100);
    timeout(Duration::from_secs(5), published.wait_for(settled))
        .await
        .expect("the load after the probe confirms the route again")
        .unwrap();

    shutdown.cancel();
    watcher.await.unwrap().unwrap();
    server.abort();
    std::fs::remove_dir_all(directory).unwrap();
}
