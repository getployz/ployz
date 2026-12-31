use std::{future::poll_fn, pin::Pin, process::Command, sync::Arc};

use super::{Transmit, UdpSocket};

fn ip(args: &str) {
    assert!(
        Command::new("ip")
            .args(args.split_whitespace())
            .status()
            .unwrap()
            .success(),
        "{args}"
    );
}

fn packets() -> u64 {
    std::fs::read_to_string("/proc/thread-self/net/dev")
        .unwrap()
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("probe0:"))
        .unwrap()
        .split_whitespace()
        .nth(9)
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
#[ignore = "needs CAP_SYS_ADMIN and CAP_NET_ADMIN to create a disposable network"]
async fn private_probes_require_a_specific_route() {
    // SAFETY: unshare takes only a flag. This current-thread test opens all sockets
    // after isolation and exits before another test can use this namespace.
    assert_eq!(unsafe { libc::unshare(libc::CLONE_NEWNET) }, 0);
    ip("link add probe0 type dummy");
    ip("link set probe0 addrgenmode none");
    ip("addr add 192.168.42.2/24 dev probe0");
    ip("link set probe0 up");
    ip("route add default via 192.168.42.1");
    ip("neigh replace 192.168.42.1 lladdr 02:00:00:00:00:01 nud permanent dev probe0");

    let mut v4 = Arc::new(UdpSocket::bind_v4(7573).unwrap()).create_sender();
    let mut v6 = Arc::new(UdpSocket::bind_v6(7573).unwrap()).create_sender();
    let mut probe = async |ip: &str, expected: u64| {
        let tx = Transmit {
            destination: format!("{ip}:7573").parse().unwrap(),
            contents: b"probe",
            src_ip: None,
            segment_size: None,
            ecn: None,
        };
        let sender = if tx.destination.is_ipv4() {
            &mut v4
        } else {
            &mut v6
        };
        let before = packets();
        poll_fn(|cx| Pin::new(&mut *sender).poll_send(&tx, cx))
            .await
            .unwrap();
        assert_eq!(packets() - before, expected, "{ip}");
    };
    probe("192.168.42.1", 1).await;
    probe("1.1.1.1", 1).await;
    probe("10.8.118.1", 0).await;
    probe("172.29.0.1", 0).await;
    probe("100.64.0.1", 0).await;
    ip("route add 10.8.0.0/16 via 192.168.42.1");
    probe("10.8.118.1", 1).await;
    ip("route del 10.8.0.0/16");
    probe("10.8.118.1", 0).await;

    ip("-6 addr add fd01::2/64 dev probe0 nodad");
    ip("-6 route add default via fd01::1");
    ip("-6 neigh replace fd01::1 lladdr 02:00:00:00:00:01 nud permanent dev probe0");
    probe("[fd01::1]", 1).await;
    probe("[fd02::1]", 0).await;
}
