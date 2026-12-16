use super::{
    MachineProxy, ProxyRoute, RouteTarget, RoutingRequest, TargetResolutionError, resolve_route,
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use ployz_core::{
    Machine, MachineId, MachineName, MachineTarget, WireGuardPublicKey, encode_grpc_frame,
};
use tokio::{net::TcpListener, sync::oneshot};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{body::Body, codegen::http, service::Routes, transport::Server};

use super::echo_service::EchoService;

#[test]
fn routing_resolves_visible_targets_without_repairing_ambiguity() {
    let local = machine('1', "local", 1);
    let first = machine('2', "duplicate", 2);
    let second = machine('3', "duplicate", 3);
    let collision = machine('4', first.id.as_str(), 4);
    let active = std::slice::from_ref(&first);
    assert_eq!(
        resolve_route(&RoutingRequest::One(target("duplicate")), active, [&second]),
        Err(TargetResolutionError::Ambiguous {
            selector: target("duplicate"),
            matches: vec![first.id, second.id],
        })
    );
    let excluded = target(second.id.as_str());
    assert_eq!(
        resolve_route(&RoutingRequest::One(excluded.clone()), active, [&second]),
        Err(TargetResolutionError::NotFound(vec![excluded]))
    );
    let visible = vec![local, first.clone(), second.clone(), collision];

    assert_eq!(
        resolve_route(&RoutingRequest::Local, &visible, []).unwrap(),
        ProxyRoute::Local
    );
    assert_eq!(
        resolve_route(&RoutingRequest::One(target("duplicate")), &visible, []),
        Err(TargetResolutionError::Ambiguous {
            selector: target("duplicate"),
            matches: vec![first.id, second.id],
        })
    );

    let ProxyRoute::One(shared_namespace) = resolve_route(
        &RoutingRequest::One(target(first.id.as_str())),
        &visible,
        [],
    )
    .unwrap() else {
        panic!("expected the exact Machine ID")
    };
    assert_eq!(shared_namespace, RouteTarget::from(&first));

    assert_eq!(
        resolve_route(&RoutingRequest::One(target("missing")), &visible, []),
        Err(TargetResolutionError::NotFound(vec![target("missing")]))
    );
    assert_eq!(
        resolve_route(&RoutingRequest::One(target("all")), &visible, []),
        Err(TargetResolutionError::NotFound(vec![target("all")]))
    );
    assert!(MachineTarget::parse("*").is_err());
}

#[test]
fn an_unknown_server_is_not_found_only_when_members_are_visible() {
    let visible = [machine('a', "alpha", 1)];
    let missing = TargetResolutionError::NotFound(vec![target("nope")]);
    let status = super::route_status(&missing, &visible);
    assert_eq!(status.code(), tonic::Code::NotFound);
    assert_eq!(status.message(), r#"No Server named "nope""#);
    assert_eq!(
        ployz_core::status_details(status.details()),
        Some(serde_json::json!({
            "inspect": ["ployz server ls"],
            "reason": "no_such_server",
            "targets": ["nope"],
        }))
    );
    assert_eq!(
        super::route_status(&missing, &[]).code(),
        tonic::Code::InvalidArgument
    );
    let ambiguous = TargetResolutionError::Ambiguous {
        selector: target("alpha"),
        matches: vec![visible[0].id],
    };
    assert_eq!(
        super::route_status(&ambiguous, &visible).code(),
        tonic::Code::InvalidArgument
    );
}

#[tokio::test]
async fn forwarding_preserves_unknown_bytes_until_the_target_is_removed() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let remote_port = listener.local_addr().unwrap().port();
    let (shutdown, shutdown_rx) = oneshot::channel();
    let remote = machine('2', "remote", 2);
    let target_proxy = MachineProxy::fixture(
        Routes::new(EchoService::default()),
        remote.id,
        remote_port,
        &[],
    );
    let server = tokio::spawn(Server::builder().serve_with_incoming_shutdown(
        target_proxy,
        TcpListenerStream::new(listener),
        async { _ = shutdown_rx.await },
    ));

    let dir = tempfile::tempdir().unwrap();
    let store = ployzd_core::machine::test_support::founder(dir.path(), "entry");
    let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
    let proxy = crate::machine_api::MachineApi::builder(owner.clone())
        .build()
        .proxy;
    proxy.insert_backend(
        (&remote).into(),
        tonic::transport::Endpoint::from_shared(format!("http://[::1]:{remote_port}"))
            .unwrap()
            .connect_lazy(),
    );
    let opaque = br#"{\"future_field\":{\"raw\":[0,255]}}"#;
    let framed = ployz_core::encode_grpc_frame(opaque);
    let request = |selector: &str| {
        http::Request::builder()
            .uri("/ployz.rpc.v2.MachineRpc/Inspect")
            .header("content-type", "application/grpc")
            .header("machine", selector)
            .body(Body::new(Full::new(Bytes::from(framed.clone()))))
            .unwrap()
    };

    let visible = std::slice::from_ref(&remote);
    let stale = proxy
        .dispatch_with_snapshot(request(remote.id.as_str()), visible)
        .await;
    assert_eq!(
        tonic::Status::from_header_map(stale.headers()).map(|status| status.code()),
        Some(tonic::Code::Unavailable)
    );
    let own = owner.record().machine().unwrap().clone();
    let assigned = remote.clone();
    owner
        .mutate(move |store| store.set_assignments_for_test(vec![own, assigned]))
        .await
        .unwrap();
    for snapshot in [visible, &[], visible] {
        let response = proxy
            .dispatch_with_snapshot(request(remote.name.as_str()), snapshot)
            .await;
        if snapshot.is_empty() {
            assert_eq!(
                tonic::Status::from_header_map(response.headers())
                    .unwrap()
                    .code(),
                tonic::Code::InvalidArgument
            );
        } else {
            assert_eq!(
                response.into_body().collect().await.unwrap().to_bytes(),
                framed
            );
        }
    }

    owner
        .mutate(move |store| {
            store.remove_members(&[ployz_core::RemovedMember {
                id: remote.id,
                public_key: Some(remote.public_key),
            }])
        })
        .await
        .unwrap()
        .unwrap();
    let mut renamed = machine('3', "renamed", 3);
    renamed.public_key = remote.public_key;
    let mut rekeyed = remote.clone();
    rekeyed.public_key = WireGuardPublicKey([4; 32]);
    for (selector, row) in [
        (remote.id.as_str(), &remote),
        (remote.name.as_str(), &remote),
        (renamed.name.as_str(), &renamed),
        (rekeyed.id.as_str(), &rekeyed),
    ] {
        let response = proxy
            .dispatch_with_snapshot(request(selector), std::slice::from_ref(row))
            .await;
        assert_eq!(
            tonic::Status::from_header_map(response.headers())
                .unwrap()
                .code(),
            tonic::Code::PermissionDenied
        );
    }

    let _ = shutdown.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn forwarding_keeps_the_cloud_routed_and_operator_marks() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let remote_port = listener.local_addr().unwrap().port();
    let (shutdown, shutdown_rx) = oneshot::channel();
    let remote = machine('2', "remote", 2);
    let target_proxy = MachineProxy::fixture(
        Routes::new(EchoService::default()),
        remote.id,
        remote_port,
        &[],
    );
    let server = tokio::spawn(Server::builder().serve_with_incoming_shutdown(
        target_proxy,
        TcpListenerStream::new(listener),
        async { _ = shutdown_rx.await },
    ));
    let local = machine('1', "local", 1);
    let proxy = MachineProxy::fixture(
        Routes::new(EchoService::default()),
        local.id,
        remote_port,
        &[&remote],
    );
    proxy.insert_backend(
        (&remote).into(),
        tonic::transport::Endpoint::from_shared(format!("http://[::1]:{remote_port}"))
            .unwrap()
            .connect_lazy(),
    );
    let request = http::Request::builder()
        .uri("/ployz.rpc.v2.MachineRpc/RequestMachineUpgrade")
        .header("content-type", "application/grpc")
        .header("machine", remote.name.as_str())
        .header(ployz_core::CLOUD_ROUTED_HEADER, "1")
        .header(ployz_core::OPERATOR_SCOPE_HEADER, "1")
        .body(Body::new(Full::new(Bytes::from(
            ployz_core::encode_grpc_frame(b"{}"),
        ))))
        .unwrap();

    let response = proxy.dispatch_with_snapshot(request, &[remote]).await;

    assert_eq!(
        response.headers().get(ployz_core::CLOUD_ROUTED_HEADER),
        Some(&http::HeaderValue::from_static("1")),
        "a Cloud request lost its mark on the way to the target Machine"
    );
    assert_eq!(
        response.headers().get(ployz_core::OPERATOR_SCOPE_HEADER),
        Some(&http::HeaderValue::from_static("1")),
        "an Operator request lost its mark on the way to the target Machine"
    );
    let _ = shutdown.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_dial_the_target_refuses_is_marked_as_never_reaching_it() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let closed_port = listener.local_addr().unwrap().port();
    drop(listener);

    let status = routed_failure(closed_port, None).await;

    assert!(
        status
            .metadata()
            .contains_key(ployz_core::TARGET_UNANSWERED_KEY),
        "an older client must still read a failed dial as the router's own failure: {status:?}"
    );
    assert!(
        status
            .metadata()
            .contains_key(ployz_core::TARGET_UNREACHED_KEY),
        "a refused dial never sent the call: {status:?}"
    );
}

#[tokio::test]
async fn a_target_that_drops_the_call_after_taking_it_may_have_reached_it() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let target = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_until_request_headers(&mut stream).await;
    });

    let status = routed_failure(port, None).await;
    target.await.unwrap();

    assert!(
        status
            .metadata()
            .contains_key(ployz_core::TARGET_UNANSWERED_KEY),
        "{status:?}"
    );
    assert!(
        !status
            .metadata()
            .contains_key(ployz_core::TARGET_UNREACHED_KEY),
        "the target held the call before it dropped: {status:?}"
    );
}

#[tokio::test]
async fn a_target_that_outlives_the_call_deadline_may_have_reached_it() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (release, released) = oneshot::channel::<()>();
    let target = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_until_request_headers(&mut stream).await;
        let _ = released.await;
    });

    let status = routed_failure(port, Some("100m")).await;
    let _ = release.send(());
    target.await.unwrap();

    assert!(
        status
            .metadata()
            .contains_key(ployz_core::TARGET_UNANSWERED_KEY),
        "{status:?}"
    );
    assert!(
        !status
            .metadata()
            .contains_key(ployz_core::TARGET_UNREACHED_KEY),
        "the target held the call when its deadline passed: {status:?}"
    );
}

#[tokio::test]
async fn a_target_s_own_router_marks_never_reach_the_caller() {
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (shutdown, shutdown_rx) = oneshot::channel();
    let server = tokio::spawn(Server::builder().serve_with_incoming_shutdown(
        MarkingService,
        TcpListenerStream::new(listener),
        async { _ = shutdown_rx.await },
    ));
    let local = machine('1', "local", 1);
    let remote = machine('2', "remote", 2);
    let proxy = MachineProxy::fixture(
        Routes::new(EchoService::default()),
        local.id,
        port,
        &[&remote],
    );
    proxy.insert_backend(
        (&remote).into(),
        tonic::transport::Endpoint::from_shared(format!("http://[::1]:{port}"))
            .unwrap()
            .connect_lazy(),
    );
    let request = http::Request::builder()
        .uri("/ployz.rpc.v2.MachineRpc/Inspect")
        .header("content-type", "application/grpc")
        .header("machine", remote.name.as_str())
        .body(Body::empty())
        .unwrap();

    let response = proxy.dispatch_with_snapshot(request, &[remote]).await;
    let (parts, body) = response.into_parts();
    let trailers = body.collect().await.unwrap().trailers().cloned().unwrap();

    for (place, headers) in [("headers", &parts.headers), ("trailers", &trailers)] {
        for mark in [
            ployz_core::TARGET_UNANSWERED_KEY,
            ployz_core::TARGET_UNREACHED_KEY,
        ] {
            assert!(
                !headers.contains_key(mark),
                "the target's {place} passed {mark} off as the entry router's: {headers:?}"
            );
        }
    }
    let _ = shutdown.send(());
    server.await.unwrap().unwrap();
}

/// A target that puts both router marks on its own response headers and trailers.
#[derive(Clone)]
struct MarkingService;

impl tower_service::Service<http::Request<Body>> for MarkingService {
    type Response = http::Response<Body>;
    type Error = std::convert::Infallible;
    type Future = std::future::Ready<Result<Self::Response, Self::Error>>;

    fn poll_ready(
        &mut self,
        _context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, _request: http::Request<Body>) -> Self::Future {
        let mut trailers = http::HeaderMap::new();
        trailers.insert("grpc-status", http::HeaderValue::from_static("14"));
        mark(&mut trailers);
        let frames = [
            Ok::<_, std::convert::Infallible>(http_body::Frame::data(Bytes::from(
                encode_grpc_frame(b"{}"),
            ))),
            Ok(http_body::Frame::trailers(trailers)),
        ];
        let body = http_body_util::StreamBody::new(tokio_stream::iter(frames));
        let mut response = http::Response::new(Body::new(body));
        response.headers_mut().insert(
            "content-type",
            http::HeaderValue::from_static("application/grpc"),
        );
        mark(response.headers_mut());
        std::future::ready(Ok(response))
    }
}

fn mark(headers: &mut http::HeaderMap) {
    for key in [
        ployz_core::TARGET_UNANSWERED_KEY,
        ployz_core::TARGET_UNREACHED_KEY,
    ] {
        headers.insert(key, http::HeaderValue::from_static("1"));
    }
}

/// The status the router answers for one call to a remote Machine listening on `port`.
async fn routed_failure(port: u16, grpc_timeout: Option<&str>) -> tonic::Status {
    let local = machine('1', "local", 1);
    let remote = machine('2', "remote", 2);
    let proxy = MachineProxy::fixture(
        Routes::new(EchoService::default()),
        local.id,
        port,
        &[&remote],
    );
    proxy.insert_backend(
        (&remote).into(),
        tonic::transport::Endpoint::from_shared(format!("http://[::1]:{port}"))
            .unwrap()
            .connect_lazy(),
    );
    let mut request = http::Request::builder()
        .uri("/ployz.rpc.v2.MachineRpc/Inspect")
        .header("content-type", "application/grpc")
        .header("machine", remote.name.as_str());
    if let Some(timeout) = grpc_timeout {
        request = request.header("grpc-timeout", timeout);
    }
    let request = request.body(Body::empty()).unwrap();

    let response = proxy.dispatch_with_snapshot(request, &[remote]).await;
    let status = tonic::Status::from_header_map(response.headers()).unwrap();
    assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    status
}

/// Reads the HTTP/2 preface and frames until the call's HEADERS frame has arrived.
async fn read_until_request_headers(stream: &mut tokio::net::TcpStream) {
    use tokio::io::AsyncReadExt;

    const PREFACE: usize = 24;
    const HEADERS: u8 = 0x1;
    let mut received = Vec::new();
    let mut frame_start = PREFACE;
    loop {
        while let Some(&[l0, l1, l2, kind, ..]) = received.get(frame_start..frame_start + 9) {
            if kind == HEADERS {
                return;
            }
            frame_start += 9 + (usize::from(l0) << 16 | usize::from(l1) << 8 | usize::from(l2));
        }
        let read = stream.read_buf(&mut received).await.unwrap();
        assert_ne!(read, 0, "the router closed before sending the call");
    }
}

fn target(value: &str) -> MachineTarget {
    MachineTarget::parse(value).unwrap()
}

fn machine(id: char, name: &str, subnet: u8) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(id.to_string().repeat(32)).unwrap(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{subnet}.0/24").parse().unwrap(),
        public_key: WireGuardPublicKey([subnet; 32]),
        waypost_key: ployz_core::WaypostPublicKey([subnet; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

#[tokio::test]
async fn legacy_selectors_are_refused_before_dispatch() {
    use tonic::codegen::Service;

    let local = machine('1', "local", 1);
    let mut proxy = MachineProxy::fixture(Routes::new(EchoService::default()), local.id, 1, &[]);
    for (method, header, value) in [
        ("SetDevice", "machines", "*"),
        ("Build", "machines", ""),
        ("BuildSource", "machines-bin", "Kg=="),
        ("Exec", "machines-bin", "!"),
    ] {
        for target in [None, Some(local.name.as_str())] {
            let mut request = http::Request::builder()
                .uri(format!("/ployz.rpc.v2.MachineRpc/{method}"))
                .header("content-type", "application/grpc")
                .header(header, value);
            if let Some(name) = target {
                request = request.header("machine", name);
            }
            let response = proxy
                .call(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                tonic::Status::from_header_map(response.headers()).map(|status| status.code()),
                Some(tonic::Code::InvalidArgument),
                "{method} {target:?}"
            );
        }
    }
}

/// The router refuses an Operator the one route no statement admits, with the words and
/// capability the handler answered it with, and serves a Full caller and every other route.
#[tokio::test]
async fn an_operator_is_refused_the_route_no_statement_admits_and_nothing_else() {
    use ployz_core::{authority::coverage::AUTHORIZATION, op, rpc::Rpc};

    let outright: Vec<_> = AUTHORIZATION
        .iter()
        .filter(|(capability, _)| ployz_core::authority::coverage::refuses_operator(capability))
        .map(|(capability, _)| *capability)
        .collect();
    assert_eq!(outright, [ployz_core::BUILD_CAPABILITY]);

    let local = machine('1', "local", 1);
    let proxy = MachineProxy::fixture(Routes::new(EchoService::default()), local.id, 1, &[]);
    let call = |path: &str, operator: bool| {
        let request = http::Request::builder()
            .uri(path)
            .header("content-type", "application/grpc");
        let request = if operator {
            request.header(ployz_core::OPERATOR_SCOPE_HEADER, "1")
        } else {
            request
        };
        request.body(Body::empty()).unwrap()
    };

    let refused = proxy
        .dispatch_with_snapshot(call(op::Build::PATH, true), std::slice::from_ref(&local))
        .await;
    let status = tonic::Status::from_header_map(refused.headers()).unwrap();
    assert_eq!(status.code(), tonic::Code::PermissionDenied);
    assert_eq!(
        status.message(),
        "This server runs only builds an approved device starts."
    );
    assert_eq!(
        ployz_core::status_details(status.details()),
        Some(serde_json::json!({ "capability": ployz_core::BUILD_CAPABILITY }))
    );

    for encoding in ["gzip", "bogus"] {
        let compressed = http::Request::builder()
            .uri(op::Build::PATH)
            .header("content-type", "application/grpc")
            .header("grpc-encoding", encoding)
            .header(ployz_core::OPERATOR_SCOPE_HEADER, "1")
            .body(Body::empty())
            .unwrap();
        let served = proxy
            .dispatch_with_snapshot(compressed, std::slice::from_ref(&local))
            .await;
        assert_eq!(
            tonic::Status::from_header_map(served.headers()).map(|status| status.code()),
            None,
            "a {encoding} Build from an Operator is left to tonic's compression refusal"
        );
    }
    let identity = http::Request::builder()
        .uri(op::Build::PATH)
        .header("content-type", "application/grpc")
        .header("grpc-encoding", "identity")
        .header(ployz_core::OPERATOR_SCOPE_HEADER, "1")
        .body(Body::empty())
        .unwrap();
    let refused = proxy
        .dispatch_with_snapshot(identity, std::slice::from_ref(&local))
        .await;
    assert_eq!(
        tonic::Status::from_header_map(refused.headers()).map(|status| status.code()),
        Some(tonic::Code::PermissionDenied)
    );

    for (path, operator) in [
        (op::Build::PATH, false),
        (op::InspectContainer::PATH, true),
        (op::MintBuildGrant::PATH, true),
    ] {
        let served = proxy
            .dispatch_with_snapshot(call(path, operator), std::slice::from_ref(&local))
            .await;
        assert_eq!(
            tonic::Status::from_header_map(served.headers()).map(|status| status.code()),
            None,
            "{path} from an Operator: {operator}"
        );
    }
}

#[tokio::test]
async fn routing_finds_a_new_assignment_by_id_even_when_profiles_are_offline() {
    use ployzd_core::owners::{MachineView, ViewedMachines};
    use tonic::codegen::Service;
    let dir = tempfile::tempdir().unwrap();
    let mut store = ployzd_core::machine::test_support::founder(dir.path(), "local");
    let local = store.record().machine().unwrap().clone();
    let named_as_local_id = machine('2', local.id.as_str(), 2);
    let hex_named = machine('3', &"a".repeat(32), 3);
    let joined = machine('4', "joined-since", 4);
    let mut renamed = hex_named.clone();
    renamed.name = MachineName::parse("before-rename").unwrap();
    store.set_assignments_for_test(vec![
        local.clone(),
        named_as_local_id.clone(),
        renamed,
        joined.clone(),
    ]);
    let mut stale = joined.clone();
    stale.waypost_key = ployz_core::WaypostPublicKey([99; 32]);
    stale.name = MachineName::parse("outdated").unwrap();
    let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
    let mut proxy = MachineProxy::new(
        Routes::new(EchoService::default()),
        &owner,
        1,
        Some(MachineView::fixed(ViewedMachines::new(
            vec![
                local.clone(),
                named_as_local_id.clone(),
                hex_named.clone(),
                stale,
            ],
            vec![],
        ))),
    );
    assert_eq!(
        proxy
            .route(&RoutingRequest::One(target("outdated")))
            .unwrap_err()
            .code(),
        tonic::Code::NotFound
    );
    let call = |target: &str| {
        let framed = encode_grpc_frame(b"{}");
        let request = http::Request::builder()
            .uri("/ployz.rpc.v2.MachineRpc/Inspect")
            .header("content-type", "application/grpc")
            .header("machine", target)
            .body(Body::new(Full::new(Bytes::from(framed.clone()))))
            .unwrap();
        (request, framed)
    };

    let (request, framed) = call(local.name.as_str());
    let response = proxy.call(request).await.unwrap();
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        framed
    );

    let (request, _) = call("unassigned");
    let response = proxy.call(request).await.unwrap();
    assert_eq!(
        tonic::Status::from_header_map(response.headers())
            .unwrap()
            .code(),
        tonic::Code::NotFound
    );

    let route = proxy
        .route(&RoutingRequest::One(target(joined.id.as_str())))
        .unwrap();
    assert!(matches!(route, ProxyRoute::One(target) if target.peer == (&joined).into()));

    for (selector, machine) in [
        (local.id.as_str(), &local),
        (named_as_local_id.id.as_str(), &named_as_local_id),
        (hex_named.name.as_str(), &hex_named),
    ] {
        assert_eq!(
            proxy.route(&RoutingRequest::One(target(selector))).unwrap(),
            ProxyRoute::One(machine.into()),
            "{selector}"
        );
    }
    assert_eq!(
        proxy
            .route(&RoutingRequest::One(target(&"b".repeat(32))))
            .unwrap_err()
            .code(),
        tonic::Code::NotFound
    );
    let resolved = proxy
        .route(&RoutingRequest::One(target(local.id.as_str())))
        .unwrap();
    owner
        .mutate(|store| store.set_assignments_for_test(Vec::new()))
        .await
        .unwrap();
    let (request, _) = call(local.id.as_str());
    let refused = proxy.dispatch(request, resolved).await;
    assert_eq!(
        tonic::Status::from_header_map(refused.headers())
            .unwrap()
            .code(),
        tonic::Code::Unavailable
    );
    assert!(
        proxy
            .route(&RoutingRequest::One(target(hex_named.name.as_str())))
            .is_err()
    );
}

#[tokio::test]
async fn removal_ends_held_mesh_calls_and_refuses_reconnects() {
    use crate::machine_api::mesh::{MeshIo, Records, channel as mesh_channel};
    use http_body_util::StreamBody;
    use std::{net::IpAddr, sync::Arc, time::Duration};
    use tokio::sync::{mpsc, watch};
    use tokio_stream::{StreamExt, wrappers::ReceiverStream};
    use tonic::transport::{Channel, Endpoint};
    use tower::ServiceExt;

    async fn incoming(peer: &Machine, records: Records) -> Channel {
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let source = IpAddr::V6(peer.management_address().0);
        let incoming = TcpListenerStream::new(listener).map(move |stream| {
            stream.map(|stream| MeshIo::incoming(stream, source, records.clone()))
        });
        tokio::spawn(Server::builder().serve_with_incoming(EchoService::default(), incoming));
        Endpoint::from_shared(format!("http://{address}"))
            .unwrap()
            .connect_lazy()
    }

    async fn call(
        channel: Channel,
    ) -> Result<(mpsc::Sender<Bytes>, Body), tonic::transport::Error> {
        let (send, receive) = mpsc::channel(1);
        let frames = ReceiverStream::new(receive)
            .map(|data| Ok::<_, std::convert::Infallible>(http_body::Frame::data(data)));
        let request = http::Request::builder()
            .uri("/ployz.rpc.v2.MachineRpc/Exec")
            .header("content-type", "application/grpc")
            .body(Body::new(StreamBody::new(frames)))
            .unwrap();
        let frame = Bytes::from(encode_grpc_frame(b"before"));
        send.send(frame.clone()).await.unwrap();
        let mut body = channel.oneshot(request).await?.into_body();
        assert_eq!(
            body.frame().await.unwrap().unwrap().into_data().unwrap(),
            frame
        );
        Ok((send, body))
    }

    let dir = tempfile::tempdir().unwrap();
    let mut store = ployzd_core::machine::test_support::founder(dir.path(), "entry");
    let removed = machine('2', "removed", 2);
    let other = machine('3', "other", 3);
    let outgoing = machine('4', "keyless", 4);
    let own = store.record().machine().unwrap().clone();
    store.set_assignments_for_test(vec![own, removed.clone(), other.clone(), outgoing.clone()]);
    let (publish, records) = watch::channel(Arc::new(store.record().clone()));
    let listener = TcpListener::bind("[::1]:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(
        Server::builder()
            .serve_with_incoming(EchoService::default(), TcpListenerStream::new(listener)),
    );
    let channel = mesh_channel((&outgoing).into(), address, records.clone()).unwrap();
    let (_sender, mut sent) = call(channel).await.unwrap();
    let (_held, mut received) = call(incoming(&removed, records.clone()).await)
        .await
        .unwrap();
    let (control, mut alive) = call(incoming(&other, records.clone()).await).await.unwrap();

    // Publish both before the single-threaded executor can wake either connection.
    for (id, public_key) in [(removed.id, Some(removed.public_key)), (outgoing.id, None)] {
        store
            .remove_members(&[ployz_core::RemovedMember { id, public_key }])
            .unwrap();
        publish.send_replace(Arc::new(store.record().clone()));
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        for body in [&mut received, &mut sent] {
            assert!(matches!(body.frame().await, None | Some(Err(_))));
        }
        assert!(
            call(incoming(&removed, records.clone()).await)
                .await
                .is_err()
        );
        let frame = Bytes::from(encode_grpc_frame(b"after"));
        control.send(frame.clone()).await.unwrap();
        assert_eq!(
            alive.frame().await.unwrap().unwrap().into_data().unwrap(),
            frame
        );
    })
    .await
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let store = ployzd_core::machine::test_support::founder(dir.path(), "entry");
    let mut record = store.record().clone();
    let own = record.machine().unwrap().clone();
    record.set_assignments_for_test(vec![own.clone(), other.clone(), outgoing.clone()]);
    publish.send_replace(Arc::new(record.clone()));
    let channel = mesh_channel((&outgoing).into(), address, records.clone()).unwrap();
    let (_sender, mut sent) = call(channel.clone()).await.unwrap();
    let (_held, mut received) = call(incoming(&outgoing, records.clone()).await)
        .await
        .unwrap();
    record.set_assignments_for_test(vec![own, other.clone()]);
    publish.send_replace(Arc::new(record.clone()));
    tokio::time::timeout(Duration::from_secs(5), async {
        for body in [&mut received, &mut sent] {
            assert!(matches!(body.frame().await, None | Some(Err(_))));
        }
        assert!(call(channel).await.is_err());
        assert!(
            call(incoming(&outgoing, records.clone()).await)
                .await
                .is_err()
        );
        let (_held, mut unaffected) = call(incoming(&other, records.clone()).await).await.unwrap();
        record.set_assignments_for_test(vec![]);
        publish.send_replace(Arc::new(record));
        assert!(matches!(unaffected.frame().await, None | Some(Err(_))));
    })
    .await
    .unwrap();
}
