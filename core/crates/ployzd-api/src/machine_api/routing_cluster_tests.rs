use crate::machine_api::MachineProxy;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use ployz_core::{Machine, MachineId, MachineName, WireGuardPublicKey, encode_grpc_frame};
use std::net::Ipv4Addr;
use tokio::{net::TcpListener as TokioTcpListener, sync::oneshot, task::JoinHandle};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{
    body::Body,
    codegen::{Service, http},
    service::Routes,
    transport::{Error as TransportError, Server},
};

use super::echo_service::EchoService;

#[tokio::test]
async fn entry_routes_by_name_and_id() {
    let local = machine('1', "entry");
    let remote = machine('2', "remote");
    let duplicate_a = machine('3', "duplicate");
    let duplicate_b = machine('4', "duplicate");
    let id_collision = machine('5', remote.id.as_str());
    let listener = TokioTcpListener::bind((Ipv4Addr::new(127, 0, 0, 2), 0))
        .await
        .unwrap();
    let remote_port = listener.local_addr().unwrap().port();
    let (remote_shutdown, remote_server) = start_target(listener, &remote, remote_port);
    let mut other_targets = Vec::new();
    for (address, machine) in [
        (Ipv4Addr::new(127, 0, 0, 3), &duplicate_a),
        (Ipv4Addr::new(127, 0, 0, 4), &duplicate_b),
        (Ipv4Addr::new(127, 0, 0, 5), &id_collision),
    ] {
        let listener = TokioTcpListener::bind((address, remote_port))
            .await
            .unwrap();
        other_targets.push(start_target(listener, machine, remote_port));
    }
    let mut entry = MachineProxy::fixture(
        Routes::new(EchoService::default()),
        local.id,
        remote_port,
        &[&remote, &duplicate_a, &duplicate_b, &id_collision],
    );

    for (machine, address) in [
        (&remote, "127.0.0.2"),
        (&duplicate_a, "127.0.0.3"),
        (&duplicate_b, "127.0.0.4"),
        (&id_collision, "127.0.0.5"),
    ] {
        entry.insert_backend(
            machine.into(),
            tonic::transport::Endpoint::from_shared(format!("http://{address}:{remote_port}"))
                .unwrap()
                .connect_lazy(),
        );
    }
    let opaque = encode_grpc_frame(br#"{"future_field":{"untouched":true}}"#);
    let direct = request(remote.name.as_str(), opaque.clone());
    let response = Service::<http::Request<Body>>::call(&mut entry, direct)
        .await
        .unwrap();
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        opaque
    );

    let response =
        Service::<http::Request<Body>>::call(&mut entry, request("duplicate", opaque.clone()))
            .await
            .unwrap();
    assert_eq!(response.headers().get("grpc-status").unwrap(), "3");

    let response = Service::<http::Request<Body>>::call(
        &mut entry,
        request(remote.id.as_str(), opaque.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        response
            .headers()
            .get("test-machine-id")
            .unwrap()
            .to_str()
            .unwrap(),
        remote.id.as_str()
    );
    assert_eq!(
        response.into_body().collect().await.unwrap().to_bytes(),
        opaque
    );

    let _ = remote_shutdown.send(());
    remote_server.await.unwrap().unwrap();

    for (shutdown, server) in other_targets {
        let _ = shutdown.send(());
        server.await.unwrap().unwrap();
    }
}

fn start_target(
    listener: TokioTcpListener,
    machine: &Machine,
    remote_port: u16,
) -> (oneshot::Sender<()>, JoinHandle<Result<(), TransportError>>) {
    let target = MachineProxy::fixture(
        Routes::new(EchoService {
            identity: Some(
                machine
                    .id
                    .as_str()
                    .parse()
                    .expect("Machine IDs are valid headers"),
            ),
        }),
        machine.id,
        remote_port,
        &[],
    );
    let (shutdown, shutdown_rx) = oneshot::channel();
    let server = tokio::spawn(Server::builder().serve_with_incoming_shutdown(
        target,
        TcpListenerStream::new(listener),
        async { _ = shutdown_rx.await },
    ));
    (shutdown, server)
}

fn request(target: &str, body: Vec<u8>) -> http::Request<Body> {
    http::Request::builder()
        .uri("/ployz.rpc.v2.MachineRpc/Inspect")
        .header("content-type", "application/grpc")
        .header("machine", target)
        .body(Body::new(Full::new(Bytes::from(body))))
        .unwrap()
}

fn machine(id: char, name: &str) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(id.to_string().repeat(32)).unwrap(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{}.0/24", id.to_digit(10).unwrap())
            .parse()
            .unwrap(),
        public_key: WireGuardPublicKey([id as u8; 32]),
        waypost_key: ployz_core::WaypostPublicKey([id as u8; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}
