//! The helper answering over UDP on loopback from what the daemon published,
//! across a daemon stop, helper restarts, stale and foreign publications.

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    path::Path,
    time::Duration,
};

use hickory_server::{
    Server,
    proto::{
        op::{Message, Query as WireQuery, ResponseCode},
        rr::{Name, RecordType},
    },
};
use ployz_core::{ContainerKind, HealthObservation, MachineId, ServiceId, ServiceName};
use tokio::net::UdpSocket;

use super::{SUBNET, addresses_of, binding, observation, running, unfiltered_table};
use crate::{
    dns::{
        forward::{Handler, Upstreams, served_at},
        process::{Follower, bind, serve_on},
        projection::Answers,
        publication::{Admission, Binding, Publication, PublicationFile, Refused, Table},
        service::DnsService,
    },
    runtime_unit::UnitSupervision,
};

const API: &str = "api.app.internal.";

/// One `ployzd dns` process: its server and the follower its poll would drive.
struct Helper {
    server: Server<Handler>,
    answers: Answers,
    follower: Follower,
}

impl Helper {
    fn start(listen: SocketAddrV4, run_dir: &Path) -> Self {
        let (udp, tcp) = bind(listen).unwrap();
        let answers = Answers::unloaded(SUBNET.parse().unwrap());
        let mut follower = Follower::new(PublicationFile::in_run_dir(run_dir), binding());
        follower.check(&answers);
        let server = serve_on(udp, tcp, answers.clone(), Upstreams::fixed(Vec::new())).unwrap();
        Self {
            server,
            answers,
            follower,
        }
    }

    fn poll(&mut self) {
        self.follower.check(&self.answers);
    }

    async fn stop(mut self) {
        self.server.shutdown_gracefully().await.unwrap();
    }
}

fn api_table() -> Table {
    unfiltered_table(&[observation(
        1,
        &MachineId::parse("a".repeat(32)).unwrap(),
        &ServiceId::parse("b".repeat(32)).unwrap(),
        &ServiceName::parse("api").unwrap(),
        ContainerKind::ServiceContainer,
        running(HealthObservation::Healthy),
        Some([10, 210, 1, 2]),
    )])
}

async fn ask(listen: SocketAddrV4, name: &str) -> Message {
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut message = Message::query();
    message.add_query(WireQuery::query(
        Name::from_ascii(name).unwrap(),
        RecordType::A,
    ));
    client
        .send_to(&message.to_vec().unwrap(), SocketAddr::V4(listen))
        .await
        .unwrap();
    let mut buf = [0u8; 4096];
    let (len, _) = tokio::time::timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .expect("an Internal DNS answer")
        .unwrap();
    Message::from_vec(buf.get(..len).unwrap()).unwrap()
}

async fn api_answers(listen: SocketAddrV4) -> (ResponseCode, Vec<Ipv4Addr>) {
    let response = ask(listen, API).await;
    (
        response.metadata.response_code,
        addresses_of(response.answers),
    )
}

/// A loopback port free for both UDP and TCP.
fn free_loopback() -> SocketAddrV4 {
    loop {
        let Ok((udp, _tcp)) = bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)) else {
            continue;
        };
        let SocketAddr::V4(listen) = udp.local_addr().unwrap() else {
            unreachable!()
        };
        return listen;
    }
}

fn daemon(run_dir: &Path, listen: SocketAddrV4) -> DnsService {
    DnsService::new(
        UnitSupervision::External,
        run_dir,
        &run_dir.join("ployz.sock"),
        Vec::new(),
        Some(listen),
    )
    .unwrap()
}

#[tokio::test]
async fn the_helper_serves_the_last_admitted_publication_through_stops_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path();
    let listen = free_loopback();
    let api = Ipv4Addr::new(10, 210, 1, 2);
    let servfail = (ResponseCode::ServFail, Vec::new());
    let nxdomain = (ResponseCode::NXDomain, Vec::new());

    // Cold start with no trusted input: internal names are unknown, not absent.
    let mut helper = Helper::start(listen, run_dir);
    assert_eq!(api_answers(listen).await, servfail);
    assert_eq!(served_at(listen.into(), Duration::from_secs(2)).await, None);

    let first = daemon(run_dir, listen);
    first.converge(Some(binding())).await.unwrap();
    first.publish_table(binding(), api_table()).unwrap();
    assert!(!first.confirmed().await, "published but not yet loaded");
    helper.poll();
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::NoError, vec![api])
    );
    assert!(first.confirmed().await);

    // The daemon stops, then the helper restarts on the same publication.
    drop(first);
    helper.stop().await;
    let mut helper = Helper::start(listen, run_dir);
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::NoError, vec![api])
    );

    // A new daemon continues past the served generation, and a narrower
    // publication withdraws the row.
    let second = daemon(run_dir, listen);
    second.converge(Some(binding())).await.unwrap();
    second.publish_table(binding(), Table::default()).unwrap();
    helper.poll();
    assert_eq!(api_answers(listen).await, nxdomain);
    assert!(second.confirmed().await);
    let file = PublicationFile::in_run_dir(run_dir);
    assert_eq!(file.read().unwrap().unwrap().generation, 2);

    // An older generation cannot revive the withdrawn row, nor can another
    // installation's publication.
    file.write(&Publication {
        binding: binding(),
        generation: 1,
        table: api_table(),
    })
    .unwrap();
    helper.poll();
    assert_eq!(api_answers(listen).await, nxdomain);
    file.write(&Publication {
        binding: other_binding(),
        generation: 9,
        table: api_table(),
    })
    .unwrap();
    helper.poll();
    assert_eq!(api_answers(listen).await, nxdomain);
    assert!(second.confirmed().await);

    // A missing publication keeps the answers served.
    file.remove().unwrap();
    helper.poll();
    assert_eq!(api_answers(listen).await, nxdomain);

    // A daemon starting beside another installation's file removes it.
    file.write(&Publication {
        binding: other_binding(),
        generation: 9,
        table: api_table(),
    })
    .unwrap();
    helper.stop().await;
    daemon(run_dir, listen)
        .converge(Some(binding()))
        .await
        .unwrap();
    assert!(!file.path().exists());

    // Restarted with nothing trusted, it routes nothing.
    let helper = Helper::start(listen, run_dir);
    assert_eq!(api_answers(listen).await, servfail);
    helper.stop().await;
}

#[test]
fn only_a_newer_generation_for_the_bound_installation_loads() {
    let publication = |binding, generation| Publication {
        binding,
        generation,
        table: Table::default(),
    };
    for (offered, served, admission) in [
        (publication(binding(), 1), None, Admission::Load),
        (publication(binding(), 3), Some(2), Admission::Load),
        (publication(binding(), 2), Some(2), Admission::Current),
        (
            publication(binding(), 1),
            Some(2),
            Admission::Refused(Refused::Older {
                offered: 1,
                served: 2,
            }),
        ),
        (
            publication(other_binding(), 3),
            None,
            Admission::Refused(Refused::OtherInstallation {
                machine: other_binding().machine,
                subnet: other_binding().subnet,
            }),
        ),
    ] {
        assert_eq!(offered.admission(binding(), served), admission);
    }
}

#[test]
fn a_publication_round_trips_through_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = PublicationFile::in_run_dir(dir.path());
    assert_eq!(file.read().unwrap(), None);
    let publication = Publication {
        binding: binding(),
        generation: 7,
        table: api_table(),
    };
    file.write(&publication).unwrap();
    assert_eq!(file.read().unwrap(), Some(publication));
}

fn other_binding() -> Binding {
    Binding {
        machine: MachineId::parse("f".repeat(32)).unwrap(),
        subnet: "10.210.9.0/24".parse().unwrap(),
    }
}
