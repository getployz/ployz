use bytes::Bytes;
use http_body_util::BodyExt;
use ployz_core::{
    Machine, MachineId, MachineName, RpcResponseBody, WireGuardPublicKey, encode_grpc_frame, op,
};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{body::Body, codegen::http, service::Routes, transport::Server};

use super::{echo_service::EchoService, serve};
use crate::machine_api::{MachineApi, test_socket};

fn echo() -> Routes {
    Routes::new(EchoService::default())
}

/// A Full caller on the local socket removes a Device only when its call names no Server or
/// this Server's exact ID. A call naming another Server, or this one by name, is refused
/// before it touches the record.
#[tokio::test]
async fn only_this_server_s_exact_id_reaches_it() {
    use ployz_core::authority::Signer;

    let dir = tempfile::tempdir().unwrap();
    let store = ployzd_core::machine::test_support::founder(dir.path(), "entry");
    let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
    let own = owner.record().id();
    let devices: Vec<_> = (1..=3_u8)
        .map(|seed| ployz_core::DeviceKey::from(Signer::from_seed(&[seed; 32]).public()))
        .collect();
    let approved = devices.clone();
    owner
        .mutate(move |store| {
            for device in approved {
                store.approve_device(device).unwrap();
            }
        })
        .await
        .unwrap();
    let socket = test_socket::socket_in(dir.path());
    let (mut client, server) =
        test_socket::served(MachineApi::builder(owner.clone()).build(), &socket).await;
    let remove = |device: ployz_core::DeviceKey, target: Option<&str>| {
        let mut request = tonic::Request::new(
            op::SetDevice::into_request(ployz_core::SetDeviceRequest::Remove {
                code: device.code(),
            })
            .encode()
            .unwrap(),
        );
        if let Some(target) = target {
            request
                .metadata_mut()
                .insert("machine", target.parse().unwrap());
        }
        request
    };

    let other = "2".repeat(32);
    for target in [other.as_str(), "entry", &own.as_str().to_uppercase()] {
        let before = format!("{:?}", owner.record());
        let status = client
            .set_device(remove(devices[0], Some(target)))
            .await
            .unwrap_err();
        assert_eq!(status.code(), tonic::Code::FailedPrecondition, "{target}");
        assert_eq!(format!("{:?}", owner.record()), before, "{target}");
    }

    for (device, target) in [(devices[0], Some(own.as_str())), (devices[1], None)] {
        let reply = client
            .set_device(remove(device, target))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap();
        assert!(
            !matches!(reply.body, RpcResponseBody::Error(_)),
            "{target:?}: {reply:?}"
        );
        assert!(!owner.record().accepts_management_client(&device.into()));
    }
    server.abort();
}

#[tokio::test]
async fn legacy_selectors_are_refused_before_dispatch() {
    use tonic::codegen::Service;

    let dir = tempfile::tempdir().unwrap();
    let store = ployzd_core::machine::test_support::founder(dir.path(), "local");
    let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
    let own = owner.record().id();
    let mut api = MachineApi::builder(owner).build();
    for (method, header, value) in [
        ("SetDevice", "machines", "*"),
        ("Build", "machines", ""),
        ("BuildSource", "machines-bin", "Kg=="),
        ("Exec", "machines-bin", "!"),
    ] {
        for target in [None, Some(own.as_str())] {
            let mut request = http::Request::builder()
                .uri(format!("/ployz.rpc.v2.MachineRpc/{method}"))
                .header("content-type", "application/grpc")
                .header(header, value);
            if let Some(id) = target {
                request = request.header("machine", id);
            }
            let response = api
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

/// This Machine refuses an Operator the one route no statement admits, with the words and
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

    let refused = serve(echo(), call(op::Build::PATH, true)).await;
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
        let served = serve(echo(), compressed).await;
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
    let refused = serve(echo(), identity).await;
    assert_eq!(
        tonic::Status::from_header_map(refused.headers()).map(|status| status.code()),
        Some(tonic::Code::PermissionDenied)
    );

    for (path, operator) in [
        (op::Build::PATH, false),
        (op::InspectContainer::PATH, true),
        (op::MintBuildGrant::PATH, true),
    ] {
        let served = serve(echo(), call(path, operator)).await;
        assert_eq!(
            tonic::Status::from_header_map(served.headers()).map(|status| status.code()),
            None,
            "{path} from an Operator: {operator}"
        );
    }
}

#[tokio::test]
async fn removal_ends_held_mesh_calls_and_refuses_reconnects() {
    use crate::machine_api::mesh::{MeshIo, Records};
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
    let leaving = machine('4', "leaving", 4);
    let own = store.record().machine().unwrap().clone();
    store.set_assignments_for_test(vec![own, removed.clone(), other.clone(), leaving.clone()]);
    let (publish, records) = watch::channel(Arc::new(store.record().clone()));
    let (_held, mut received) = call(incoming(&removed, records.clone()).await)
        .await
        .unwrap();
    let (control, mut alive) = call(incoming(&other, records.clone()).await).await.unwrap();

    store
        .remove_members(&[ployz_core::RemovedMember {
            id: removed.id,
            public_key: Some(removed.public_key),
        }])
        .unwrap();
    publish.send_replace(Arc::new(store.record().clone()));

    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(matches!(received.frame().await, None | Some(Err(_))));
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
    record.set_assignments_for_test(vec![own.clone(), other.clone(), leaving.clone()]);
    publish.send_replace(Arc::new(record.clone()));
    let (_held, mut received) = call(incoming(&leaving, records.clone()).await)
        .await
        .unwrap();
    record.set_assignments_for_test(vec![own, other.clone()]);
    publish.send_replace(Arc::new(record.clone()));
    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(matches!(received.frame().await, None | Some(Err(_))));
        assert!(
            call(incoming(&leaving, records.clone()).await)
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
