use std::{net::Ipv6Addr, time::Duration};

use ployz_core::{MachineId, ManagementAddress};
use tokio::time::Instant;

use super::{Heard, Misses};

const EVERY: Duration = Duration::from_secs(5);

fn id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

fn address(last: u16) -> ManagementAddress {
    ManagementAddress(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, last))
}

/// Rounds an interval apart, starting at `start`.
fn at(start: Instant, round: u32) -> Instant {
    start + EVERY * round
}

#[test]
fn two_misses_in_a_row_name_a_peer_and_one_answer_clears_it() {
    let (a, b) = (id('a'), id('b'));
    let t = Instant::now();
    let mut misses = Misses::default();
    let round = [(a, address(1), false), (b, address(2), true)];

    assert!(misses.round(&round, at(t, 0), EVERY).unanswered.is_empty());
    assert_eq!(misses.round(&round, at(t, 1), EVERY).unanswered, vec![a]);
    assert_eq!(misses.round(&round, at(t, 2), EVERY).unanswered, vec![a]);
    let answered = [(a, address(1), true), (b, address(2), true)];
    assert!(
        misses
            .round(&answered, at(t, 3), EVERY)
            .unanswered
            .is_empty()
    );
}

#[test]
fn an_answer_between_misses_starts_the_count_again() {
    let a = id('a');
    let t = Instant::now();
    let mut misses = Misses::default();

    assert!(
        misses
            .round(&[(a, address(1), false)], at(t, 0), EVERY)
            .unanswered
            .is_empty()
    );
    assert!(
        misses
            .round(&[(a, address(1), true)], at(t, 1), EVERY)
            .unanswered
            .is_empty()
    );
    assert!(
        misses
            .round(&[(a, address(1), false)], at(t, 2), EVERY)
            .unanswered
            .is_empty()
    );
}

#[test]
fn a_peer_is_heard_once_it_answers_and_unknown_before() {
    let (a, b) = (id('a'), id('b'));
    let t = Instant::now();
    let mut misses = Misses::default();

    // A first miss names nothing either way: `b` never answered.
    assert_eq!(
        misses.round(
            &[(a, address(1), true), (b, address(2), false)],
            at(t, 0),
            EVERY
        ),
        Heard {
            answered: vec![a],
            service_paths: Default::default(),
            unanswered: Vec::new(),
        }
    );
    // One miss withdraws the previous answer without naming it unanswered yet.
    assert_eq!(
        misses.round(
            &[(a, address(1), false), (b, address(2), false)],
            at(t, 1),
            EVERY
        ),
        Heard {
            answered: vec![],
            service_paths: Default::default(),
            unanswered: vec![b],
        }
    );
}

#[test]
fn a_peer_no_longer_probed_is_forgotten() {
    let a = id('a');
    let t = Instant::now();
    let mut misses = Misses::default();
    let missed = [(a, address(1), false)];

    misses.round(&missed, at(t, 0), EVERY);
    assert_eq!(misses.round(&missed, at(t, 1), EVERY).unanswered, vec![a]);
    assert!(misses.round(&[], at(t, 2), EVERY).unanswered.is_empty());
    assert!(misses.round(&missed, at(t, 3), EVERY).unanswered.is_empty());
}

#[test]
fn a_miss_sooner_than_an_interval_after_the_last_does_not_count() {
    let a = id('a');
    let t = Instant::now();
    let mut misses = Misses::default();
    let missed = [(a, address(1), false)];

    assert!(misses.round(&missed, t, EVERY).unanswered.is_empty());
    // A round brought forward by a new peer list, a moment after the first miss.
    assert!(
        misses
            .round(&missed, t + EVERY / 5, EVERY)
            .unanswered
            .is_empty()
    );
    assert!(
        misses
            .round(&missed, t + EVERY - Duration::from_millis(1), EVERY)
            .unanswered
            .is_empty()
    );
    assert_eq!(misses.round(&missed, t + EVERY, EVERY).unanswered, vec![a]);
}

#[test]
fn a_peer_at_a_new_address_starts_again() {
    let a = id('a');
    let t = Instant::now();
    let mut misses = Misses::default();

    misses.round(&[(a, address(1), false)], at(t, 0), EVERY);
    assert!(
        misses
            .round(&[(a, address(2), false)], at(t, 1), EVERY)
            .unanswered
            .is_empty()
    );
    assert_eq!(
        misses
            .round(&[(a, address(2), false)], at(t, 2), EVERY)
            .unanswered,
        vec![a]
    );
}

/// A Cluster's worth of peers that all stopped answering is named unanswered within the
/// ten seconds the docs promise, though every probe waits out its timeout.
#[tokio::test(start_paused = true)]
async fn every_peer_of_a_full_cluster_going_silent_is_named_within_ten_seconds() {
    let peers: Vec<_> = (1..=254_u16)
        .map(|last| {
            let id = MachineId::parse(format!("{last:032x}")).unwrap();
            super::Peer {
                id,
                management: address(last),
                gateway: std::net::Ipv4Addr::new(10, 210, u8::try_from(last).unwrap(), 1),
            }
        })
        .collect();
    let (_peers_tx, peers_rx) = tokio::sync::watch::channel(peers.clone());
    let (heard_tx, mut heard) = tokio::sync::watch::channel(Heard::default());
    let started = Instant::now();
    tokio::spawn(super::probe_peers(
        peers_rx,
        heard_tx,
        super::PROBE_INTERVAL,
        super::PATH_INTERVAL,
        |_| async {
            tokio::time::sleep(super::PROBE_TIMEOUT).await;
            false
        },
        async |_| vec![],
    ));
    heard
        .wait_for(|heard| heard.unanswered.len() == peers.len())
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// A cut service path leaves DNS and ingress within two seconds, and a healed one returns
/// as fast, while every daemon probe waits out its whole timeout.
#[tokio::test(start_paused = true)]
async fn a_cut_service_path_is_named_within_two_seconds_and_a_heal_as_fast() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let peer = super::Peer {
        id: id('a'),
        management: address(1),
        gateway: std::net::Ipv4Addr::new(10, 210, 1, 1),
    };
    let (_peers_tx, peers_rx) = tokio::sync::watch::channel(vec![peer]);
    let (heard_tx, mut heard) = tokio::sync::watch::channel(Heard::default());
    let cut = AtomicBool::new(false);
    let probes = super::probe_peers(
        peers_rx,
        heard_tx,
        super::PROBE_INTERVAL,
        super::PATH_INTERVAL,
        |_| async {
            tokio::time::sleep(super::PROBE_TIMEOUT).await;
            true
        },
        async |_| {
            if cut.load(Ordering::Relaxed) {
                // Every attempt goes unanswered.
                tokio::time::sleep(Duration::from_millis(750)).await;
                vec![(peer.id, false)]
            } else {
                vec![(peer.id, true)]
            }
        },
    );
    let check = async {
        let path =
            |want: bool| move |heard: &Heard| heard.service_paths.get(&peer.id) == Some(&want);
        heard.wait_for(path(true)).await.unwrap();
        // Mid daemon round, so only the path loop can notice in time.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        cut.store(true, Ordering::Relaxed);
        let cut_at = Instant::now();
        heard.wait_for(path(false)).await.unwrap();
        let named = cut_at.elapsed();
        cut.store(false, Ordering::Relaxed);
        let healed_at = Instant::now();
        heard.wait_for(path(true)).await.unwrap();
        (named, healed_at.elapsed())
    };
    let (named, healed) = tokio::select! {
        () = probes => unreachable!("the probes run until dropped"),
        found = check => found,
    };
    assert!(named < Duration::from_secs(2), "named after {named:?}");
    assert!(healed < Duration::from_secs(2), "healed after {healed:?}");
}

mod dialer {
    use std::{convert::Infallible, future::Ready, net::Ipv6Addr, time::Duration};

    use ployz_core::ManagementAddress;
    use tokio::net::TcpListener;
    use tokio_stream::wrappers::TcpListenerStream;
    use tonic::{
        body::Body,
        codegen::{Service, http},
        server::NamedService,
        transport::Server,
    };

    use super::super::Dialer;

    const LOOPBACK: ManagementAddress = ManagementAddress(Ipv6Addr::LOCALHOST);
    const SHORT: Duration = Duration::from_millis(300);

    /// A daemon that refuses every call with one gRPC status, as a trailers-only reply.
    #[derive(Clone)]
    struct Refusing(&'static str);

    impl Service<http::Request<Body>> for Refusing {
        type Response = http::Response<Body>;
        type Error = Infallible;
        type Future = Ready<Result<Self::Response, Self::Error>>;

        fn poll_ready(
            &mut self,
            _context: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn call(&mut self, _request: http::Request<Body>) -> Self::Future {
            let mut response = http::Response::new(Body::empty());
            let headers = response.headers_mut();
            headers.insert(
                "content-type",
                http::HeaderValue::from_static("application/grpc"),
            );
            headers.insert("grpc-status", http::HeaderValue::from_static(self.0));
            std::future::ready(Ok(response))
        }
    }

    impl NamedService for Refusing {
        const NAME: &'static str = "ployz.rpc.v2.MachineRpc";
    }

    async fn serve(code: &'static str) -> u16 {
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(
            Server::builder()
                .add_service(Refusing(code))
                .serve_with_incoming(TcpListenerStream::new(listener)),
        );
        port
    }

    #[tokio::test]
    async fn a_refusal_from_the_daemon_counts_as_an_answer() {
        // PermissionDenied, and an Unavailable the daemon itself sent.
        for code in ["7", "14"] {
            let dialer = Dialer::with_timeout(serve(code).await, SHORT);
            assert!(dialer.answers(LOOPBACK).await, "grpc-status {code}");
            assert_eq!(
                dialer.channels.lock().unwrap().len(),
                1,
                "an answer keeps its channel"
            );
        }
    }

    #[tokio::test]
    async fn a_refused_connection_is_a_miss() {
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(!Dialer::with_timeout(port, SHORT).answers(LOOPBACK).await);
    }

    #[tokio::test]
    async fn a_daemon_that_never_replies_is_a_miss() {
        // The kernel accepts the connection, but nothing speaks HTTP/2 on it.
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dialer = Dialer::with_timeout(port, SHORT);
        let started = std::time::Instant::now();
        assert!(!dialer.answers(LOOPBACK).await);
        assert!(started.elapsed() < SHORT * 3);
        // The stalled connection isn't kept: the next probe dials afresh.
        assert!(dialer.channels.lock().unwrap().is_empty());
        drop(listener);
    }
}
