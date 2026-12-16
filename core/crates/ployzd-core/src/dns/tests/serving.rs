//! The helper answering over UDP on loopback from what the daemon published,
//! across a daemon stop, helper restarts, stale and foreign publications.

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    os::fd::{AsFd, OwnedFd},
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
use ployz_core::{
    ContainerKind, HealthObservation, MachineId, ServiceId, ServiceName, reach::Reach,
    service_containers,
};
use tokio::net::UdpSocket;

use super::{addresses_of, binding, observation, running, unfiltered_table};
use crate::{
    dns::{
        forward::{Handler, Upstreams, served_at},
        process::{Follower, adopt, bind, serve_on},
        projection::Answers,
        publication::{Admission, Binding, Publication, PublicationFile, Refused, Table},
        service::DnsService,
    },
    machine::test_support::founder,
    runtime_unit::UnitSupervision,
};

const API: &str = "api.app.internal.";

/// One `ployzd dns` process: its server and the follower its poll would drive.
pub(crate) struct Helper {
    server: Server<Handler>,
    answers: Answers,
    follower: Follower,
    /// What systemd's fd store would hold: copies of the pair it serves on.
    stored: Vec<(String, OwnedFd)>,
}

impl Helper {
    fn start(listen: SocketAddrV4, run_dir: &Path) -> Self {
        Self::start_for(listen, run_dir, binding())
    }

    pub(crate) async fn paired(run_dir: &Path, binding: Binding) -> (DnsService, Self) {
        let listen = free_loopback();
        let service = daemon(run_dir, listen);
        service.converge(Some(binding)).await.unwrap();
        (service, Self::start_for(listen, run_dir, binding))
    }

    fn start_for(listen: SocketAddrV4, run_dir: &Path, binding: Binding) -> Self {
        let (udp, tcp) = bind(listen).unwrap();
        Self::on(udp, tcp, run_dir, binding)
    }

    /// The next process, started with what the previous one stored.
    fn adopting(stored: Vec<(String, OwnedFd)>, listen: SocketAddrV4, run_dir: &Path) -> Self {
        let (kept, stale) = adopt(stored, listen);
        assert!(stale.is_empty());
        let (udp, tcp) = kept.expect("the stored pair");
        Self::on(udp, tcp, run_dir, binding())
    }

    fn on(
        udp: std::net::UdpSocket,
        tcp: std::net::TcpListener,
        run_dir: &Path,
        binding: Binding,
    ) -> Self {
        let stored = stored(&udp, &tcp);
        let answers = Answers::unloaded(binding.subnet.into());
        let mut follower = Follower::new(run_dir, binding, &answers);
        follower.check(&answers);
        let server = serve_on(udp, tcp, answers.clone(), Upstreams::fixed(Vec::new())).unwrap();
        Self {
            server,
            answers,
            follower,
            stored,
        }
    }

    pub(crate) async fn reopen(
        daemon_before: &DnsService,
        run_dir: &Path,
        binding: Binding,
    ) -> DnsService {
        let listen = daemon_before.listen(binding);
        let service = daemon(run_dir, listen);
        service.converge(Some(binding)).await.unwrap();
        service
    }

    pub(crate) fn poll(&mut self) {
        self.follower.check(&self.answers);
    }

    pub(crate) async fn stop(self) {
        self.restart().await;
    }

    /// Stop, handing on what the store holds.
    async fn restart(mut self) -> Vec<(String, OwnedFd)> {
        self.server.shutdown_gracefully().await.unwrap();
        self.stored
    }
}

fn stored(udp: &std::net::UdpSocket, tcp: &std::net::TcpListener) -> Vec<(String, OwnedFd)> {
    vec![
        ("udp".to_owned(), udp.as_fd().try_clone_to_owned().unwrap()),
        ("tcp".to_owned(), tcp.as_fd().try_clone_to_owned().unwrap()),
    ]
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
    let mut addresses = addresses_of(response.answers);
    addresses.sort();
    (response.metadata.response_code, addresses)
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
    let mut service = DnsService::new(
        UnitSupervision::External,
        run_dir,
        &run_dir.join("ployz.sock"),
        Vec::new(),
    )
    .unwrap();
    service.loopback = Some(listen);
    service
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

    // Restarted, it serves the answers it kept, not the removed input.
    let helper = Helper::start(listen, run_dir);
    assert_eq!(api_answers(listen).await, nxdomain);
    helper.stop().await;
}

fn two_copy_table(copies: &[(u8, char, [u8; 4])]) -> Table {
    let observations: Vec<_> = copies
        .iter()
        .map(|&(suffix, machine, address)| {
            observation(
                suffix,
                &MachineId::parse(machine.to_string().repeat(32)).unwrap(),
                &ServiceId::parse("b".repeat(32)).unwrap(),
                &ServiceName::parse("api").unwrap(),
                ContainerKind::ServiceContainer,
                running(HealthObservation::Healthy),
                Some(address),
            )
        })
        .collect();
    unfiltered_table(&observations)
}

#[tokio::test]
async fn a_helper_restarted_alone_keeps_a_confirmed_withdrawal_over_a_stale_input() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path();
    let listen = free_loopback();
    let local = [10, 210, 1, 2];
    let remote = [10, 210, 2, 3];
    let withdrawn = [10, 210, 2, 4];
    let wide = two_copy_table(&[(1, 'a', local), (2, 'c', remote), (3, 'c', withdrawn)]);
    let narrow = two_copy_table(&[(1, 'a', local), (2, 'c', remote)]);
    let last_good = (
        ResponseCode::NoError,
        vec![Ipv4Addr::from(local), Ipv4Addr::from(remote)],
    );

    let mut helper = Helper::start(listen, run_dir);
    let publisher = daemon(run_dir, listen);
    publisher.converge(Some(binding())).await.unwrap();
    publisher.publish_table(binding(), wide.clone()).unwrap();
    helper.poll();
    assert!(publisher.confirmed().await);
    let file = PublicationFile::in_run_dir(run_dir);
    let stale = file.read().unwrap().unwrap();
    publisher.publish_table(binding(), narrow).unwrap();
    helper.poll();
    assert!(
        publisher.confirmed().await,
        "the narrower generation is confirmed"
    );
    assert_eq!(api_answers(listen).await, last_good);

    // Both stop, the input goes back to the previous generation, and only the
    // helper comes back.
    drop(publisher);
    helper.stop().await;
    file.write(&stale).unwrap();
    let helper = Helper::start(listen, run_dir);
    assert_eq!(api_answers(listen).await, last_good);
    assert_eq!(
        served_at(listen.into(), Duration::from_secs(2)).await,
        Some((binding(), 2))
    );

    // A daemon starting while the helper is down continues past what the helper
    // kept, not past the stale input, so its next generation loads.
    helper.stop().await;
    let publisher = daemon(run_dir, listen);
    publisher.converge(Some(binding())).await.unwrap();
    publisher.publish_table(binding(), wide).unwrap();
    let mut helper = Helper::start(listen, run_dir);
    helper.poll();
    assert!(publisher.confirmed().await);
    assert_eq!(api_answers(listen).await.1.len(), 3);

    // A reset clears what the helper kept: restarted, it routes nothing.
    helper.stop().await;
    publisher.converge(None).await.unwrap();
    let helper = Helper::start(listen, run_dir);
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::ServFail, Vec::new())
    );
    helper.stop().await;
}

#[tokio::test]
async fn a_machine_that_loses_its_assignments_withdraws_kept_answers() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path();
    let listen = free_loopback();
    let store = founder(&run_dir.join("data"), "edge");
    let mut record = store.record().clone();
    let own = Binding::of(&record).unwrap();
    let address = [10, 210, 1, 2];
    let observations = [observation(
        1,
        &own.machine,
        &ServiceId::parse("b".repeat(32)).unwrap(),
        &ServiceName::parse("api").unwrap(),
        ContainerKind::ServiceContainer,
        running(HealthObservation::Healthy),
        Some(address),
    )];
    let containers = service_containers(observations.iter().cloned());
    let pass = Reach::new(own.machine).pass(&containers, &Default::default(), &Default::default());
    let answers = Answers::unloaded(own.subnet.into());
    let follower = |answers: &Answers| Follower::new(run_dir, own, answers);
    let (udp, tcp) = bind(listen).unwrap();
    let mut helper = follower(&answers);
    let server = serve_on(udp, tcp, answers.clone(), Upstreams::fixed(Vec::new())).unwrap();
    let stop = |mut server: Server<Handler>| async move {
        server.shutdown_gracefully().await.unwrap();
    };

    let publisher = daemon(run_dir, listen);
    publisher.follow(&record).await.unwrap();
    publisher
        .publish(&record, &observations, &pass, None, &Default::default())
        .unwrap();
    helper.check(&answers);
    assert!(publisher.confirmed().await);
    assert_eq!(api_answers(listen).await.1, [Ipv4Addr::from(address)]);
    let stale = PublicationFile::in_run_dir(run_dir)
        .read()
        .unwrap()
        .unwrap();

    // Disputed or removed: the next record withdraws every answer, and later
    // routes the caller still hands over publish none.
    record.set_assignments_for_test(Vec::new());
    publisher.follow(&record).await.unwrap();
    helper.check(&answers);
    assert!(publisher.confirmed().await);
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::NXDomain, Vec::new())
    );
    publisher
        .publish(&record, &observations, &pass, None, &Default::default())
        .unwrap();
    helper.check(&answers);
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::NXDomain, Vec::new())
    );

    // A daemon stop preserves the withdrawal through a helper restart beside the
    // stale input.
    publisher.stopping(false).await;
    drop(publisher);
    stop(server).await;
    PublicationFile::in_run_dir(run_dir).write(&stale).unwrap();
    let answers = Answers::unloaded(own.subnet.into());
    let (udp, tcp) = bind(listen).unwrap();
    let mut helper = follower(&answers);
    helper.check(&answers);
    let server = serve_on(udp, tcp, answers.clone(), Upstreams::fixed(Vec::new())).unwrap();
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::NXDomain, Vec::new())
    );
    stop(server).await;
}

#[tokio::test]
async fn a_helper_discards_answers_another_installation_kept() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path();
    let listen = free_loopback();
    let kept = PublicationFile::kept_in(run_dir);
    kept.prepare_dir().unwrap();
    kept.write(&Publication {
        binding: other_binding(),
        generation: 9,
        table: api_table(),
    })
    .unwrap();
    let helper = Helper::start(listen, run_dir);
    assert_eq!(
        api_answers(listen).await,
        (ResponseCode::ServFail, Vec::new())
    );
    assert_eq!(kept.read().unwrap(), None);
    helper.stop().await;
}

#[test]
fn a_publication_file_is_read_only_when_no_one_else_can_change_it() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let file = PublicationFile::in_run_dir(dir.path());
    let publication = Publication {
        binding: binding(),
        generation: 1,
        table: Table::default(),
    };
    file.write(&publication).unwrap();
    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(file.read().is_err(), "others can write it");

    let target = dir.path().join("elsewhere.json");
    std::fs::rename(file.path(), &target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&target, file.path()).unwrap();
    assert!(file.read().is_err(), "a symlink");

    std::fs::remove_file(file.path()).unwrap();
    std::fs::write(file.path(), vec![b' '; (64 << 20) + 1]).unwrap();
    assert!(file.read().is_err(), "over the size bound");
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

#[tokio::test]
async fn a_query_sent_while_the_helper_restarts_is_answered_by_the_next_helper() {
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path();
    let listen = free_loopback();
    let publisher = daemon(run_dir, listen);
    publisher.converge(Some(binding())).await.unwrap();
    publisher.publish_table(binding(), api_table()).unwrap();
    let mut helper = Helper::start(listen, run_dir);
    helper.poll();
    assert!(publisher.confirmed().await);

    let stored = helper.restart().await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut query = Message::query();
    query.add_query(WireQuery::query(
        Name::from_ascii(API).unwrap(),
        RecordType::A,
    ));
    client
        .send_to(&query.to_vec().unwrap(), SocketAddr::V4(listen))
        .await
        .unwrap();
    let helper = Helper::adopting(stored, listen, run_dir);
    let mut buf = [0u8; 4096];
    let (len, _) = tokio::time::timeout(Duration::from_secs(2), client.recv_from(&mut buf))
        .await
        .expect("an answer to the query sent during the restart")
        .expect("no port-unreachable during the restart");
    let answer = Message::from_vec(buf.get(..len).unwrap()).unwrap();
    assert_eq!(
        addresses_of(answer.answers),
        vec![Ipv4Addr::new(10, 210, 1, 2)]
    );
    helper.stop().await;
}

#[test]
fn a_helper_adopts_only_one_stored_pair_bound_where_it_listens() {
    let listen = free_loopback();
    let (udp, tcp) = bind(listen).unwrap();
    let elsewhere = free_loopback();
    let (old_udp, old_tcp) = bind(elsewhere).unwrap();
    let pair = || stored(&udp, &tcp);
    let named = |name: &str, fd: OwnedFd| (name.to_owned(), fd);
    let cases = [
        ("the pair, names ignored", pair(), true, vec![]),
        (
            "an earlier subnet's pair",
            stored(&old_udp, &old_tcp),
            false,
            vec!["udp", "tcp"],
        ),
        (
            "a half pair",
            pair().into_iter().take(1).collect(),
            false,
            vec!["udp"],
        ),
        (
            "duplicates",
            pair()
                .into_iter()
                .chain(
                    stored(&udp, &tcp)
                        .into_iter()
                        .map(|(name, fd)| named(&format!("{name}-again"), fd)),
                )
                .collect(),
            true,
            vec!["udp-again", "tcp-again"],
        ),
        (
            "an old pair beside the right one",
            stored(&old_udp, &old_tcp)
                .into_iter()
                .map(|(name, fd)| named(&format!("old-{name}"), fd))
                .chain(pair())
                .collect(),
            true,
            vec!["old-udp", "old-tcp"],
        ),
    ];
    for (case, inherited, adopted, expected_stale) in cases {
        let (kept, stale) = adopt(inherited, listen);
        assert_eq!(kept.is_some(), adopted, "{case}");
        if let Some((udp, tcp)) = kept {
            assert_eq!(udp.local_addr().unwrap(), SocketAddr::V4(listen), "{case}");
            assert_eq!(tcp.local_addr().unwrap(), SocketAddr::V4(listen), "{case}");
        }
        assert_eq!(stale, expected_stale, "{case}");
    }
}
