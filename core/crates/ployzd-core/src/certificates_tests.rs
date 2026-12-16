use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    time::{Duration, UNIX_EPOCH},
};

use super::{
    DoorStanding, challenge_probe_addresses, door_standing, ingress_challenge_ips, machine_jitter,
    ordering_machines, renewal_window, verify_answers,
};
use ployz_core::{
    ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
    ContainerRuntimeObservation, DEFAULT_RENEW_AT_LIFETIME_FRACTION, HealthObservation,
    IngressHost, MACHINE_API_PORT, Machine, MachineId, Namespace, PortPublication,
    ResolvedServiceSpec, ServiceId, ServiceName,
};
use serde_json::json;

#[test]
fn renewal_window_is_two_thirds_of_the_certificate_lifetime() {
    let day = Duration::from_secs(86_400);
    let start = UNIX_EPOCH;
    assert_eq!(
        renewal_window(start, start + day * 90, DEFAULT_RENEW_AT_LIFETIME_FRACTION).unwrap(),
        start + day * 60
    );
    assert_eq!(
        renewal_window(start, start + day * 6, DEFAULT_RENEW_AT_LIFETIME_FRACTION).unwrap(),
        start + day * 4
    );
}

#[test]
fn renewal_window_uses_the_policy_fraction() {
    let start = UNIX_EPOCH;
    let life = Duration::from_secs(100);
    assert_eq!(
        renewal_window(start, start + life, 0.5).unwrap(),
        start + Duration::from_secs(50)
    );
}

#[test]
fn machine_jitter_stays_inside_its_span() {
    let span = Duration::from_secs(3 * 86_400);
    let first = machine_jitter(&machine_id("a"), span);
    let second = machine_jitter(&machine_id("f"), span);
    assert!(first < span, "{first:?}");
    assert!(second < span, "{second:?}");
    assert_ne!(first, second);
    assert_eq!(machine_jitter(&machine_id("a"), span), first);
}

#[test]
fn probe_addresses_are_the_ingress_intersection_or_every_proxy_address() {
    let ingress_ips = BTreeSet::from([ip("192.0.2.1"), ip("192.0.2.2")]);
    let direct = ployz_core::ClusterRoute::Direct;
    let proxy = ployz_core::ClusterRoute::ViaProxy;
    assert_eq!(
        challenge_probe_addresses(
            &[ip("192.0.2.2"), ip("198.51.100.10")],
            &ingress_ips,
            direct
        ),
        vec![socket("192.0.2.2")]
    );
    assert_eq!(
        challenge_probe_addresses(&[ip("198.51.100.10")], &ingress_ips, direct),
        Vec::<SocketAddr>::new()
    );
    assert_eq!(
        challenge_probe_addresses(
            &[ip("198.51.100.10"), ip("198.51.100.11")],
            &ingress_ips,
            proxy
        ),
        vec![socket("198.51.100.10"), socket("198.51.100.11")]
    );
    assert_eq!(
        challenge_probe_addresses(&[], &ingress_ips, proxy),
        Vec::<SocketAddr>::new()
    );
}

#[test]
fn ingress_challenge_ips_come_from_running_ingress_machines() {
    let local = machine_with_endpoint("a", "192.0.2.1");
    let remote = machine_with_endpoint("b", "192.0.2.2");
    let mut ingress = observation(1, "ingress", Vec::new());
    ingress
        .try_update(|parts| {
            parts.machine_id = local.id;
            parts.resolved_spec.name = ServiceName::parse("ingress").unwrap();
            parts.namespace = Namespace::system();
        })
        .unwrap();
    let mut down = observation(2, "ingress", Vec::new());
    down.try_update(|parts| {
        parts.machine_id = remote.id;
        parts.resolved_spec.name = ServiceName::parse("ingress").unwrap();
        parts.namespace = Namespace::system();
        parts.runtime = ContainerRuntimeObservation::Exited { code: 1 };
    })
    .unwrap();
    let mut user = observation(3, "caddy", Vec::new());
    user.try_update(|parts| parts.machine_id = remote.id)
        .unwrap();
    assert_eq!(
        ingress_challenge_ips(&[local, remote], &[ingress, down, user]),
        BTreeSet::from([ip("192.0.2.1")])
    );
}

fn door_on(machine: &Machine, spec: &ResolvedServiceSpec) -> ContainerObservation {
    let mut door = observation(4, spec.name.as_str(), Vec::new());
    door.try_update(|parts| {
        parts.machine_id = machine.id;
        parts.namespace = Namespace::system();
        parts.resolved_spec = spec.clone();
    })
    .unwrap();
    door
}

#[test]
fn a_server_with_the_public_door_closed_is_never_ranked_or_probed() {
    let open = machine_with_endpoint("a", "192.0.2.1");
    let closed = machine_with_endpoint("b", "192.0.2.2");
    let proxy = ServiceId::parse("c".repeat(32)).unwrap();
    let token = ployz_core::Ciphertext::from_bytes(vec![7; 48]);
    let public = crate::images::DoorSpecs::public(proxy);
    let tunnel =
        crate::images::DoorSpecs::new(proxy, ployz_core::IngressPorts::Closed, Some(&token));
    let observations = [
        door_on(&open, &public.holder),
        door_on(&open, &public.proxy),
        door_on(&closed, &tunnel.holder),
        door_on(&closed, &tunnel.proxy),
        door_on(&closed, &tunnel.tunnel.as_ref().unwrap().connector),
    ];
    let standing = door_standing(&observations);
    assert_eq!(
        standing,
        DoorStanding {
            public: BTreeSet::from([open.id]),
            closed: BTreeSet::from([closed.id]),
        }
    );
    let machines = [open.clone(), closed.clone()];
    assert_eq!(
        ordering_machines(&machines, &standing).collect::<Vec<_>>(),
        [&open.id]
    );
    assert_eq!(
        ingress_challenge_ips(&machines, &observations),
        BTreeSet::from([ip("192.0.2.1")]),
        "a closed Server answers no challenge"
    );

    let both = [
        door_on(&closed, &tunnel.holder),
        door_on(&closed, &public.holder),
    ];
    assert!(
        door_standing(&both).closed.is_empty(),
        "a Server mid-switch, with a public holder still up, is open"
    );
}

#[test]
fn only_a_door_that_may_serve_counts_toward_a_servers_standing() {
    let server = machine_with_endpoint("a", "192.0.2.1");
    let proxy = ServiceId::parse("c".repeat(32)).unwrap();
    let public = crate::images::DoorSpecs::public(proxy);
    let with_runtime = |door: ContainerObservation, runtime| {
        let mut door = door;
        door.try_update(|parts| parts.runtime = runtime).unwrap();
        door
    };
    let down = ContainerRuntimeObservation::Exited { code: 1 };
    let failing = ContainerRuntimeObservation::Running {
        health: HealthObservation::Failing,
    };

    assert_eq!(
        door_standing(&[with_runtime(door_on(&server, &public.holder), down.clone())]),
        DoorStanding::default(),
        "an exited holder holds no door"
    );
    assert_eq!(
        door_standing(&[with_runtime(
            door_on(&server, &public.holder),
            ContainerRuntimeObservation::Paused
        )]),
        DoorStanding::default(),
        "a paused holder holds no door"
    );
    assert_eq!(
        door_standing(&[with_runtime(door_on(&server, &public.holder), failing)]),
        DoorStanding {
            public: BTreeSet::from([server.id]),
            closed: BTreeSet::new(),
        },
        "a running holder with a failing health check still holds its door"
    );
    assert_eq!(
        door_standing(&[
            door_on(&server, &public.proxy),
            with_runtime(door_on(&server, &public.proxy), down),
        ]),
        DoorStanding::default(),
        "a Caddy that joins the holder's network holds no door of its own"
    );

    let mut impostor = door_on(&server, &public.holder);
    impostor
        .try_update(|parts| parts.namespace = Namespace::parse("app").unwrap())
        .unwrap();
    assert_eq!(
        door_standing(&[impostor]),
        DoorStanding::default(),
        "a holder spec outside the system Namespace is no door"
    );
}

#[tokio::test]
async fn verify_answers_report_status_location_and_body_or_no_answer() {
    let body = serve_once("200 OK", "", "0123456789abcdef0123456789abcdef");
    let redirect = serve_once(
        "301 Moved Permanently",
        "Location: https://app.example.com/.ployz-verify\r\n",
        "",
    );
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let client = ployz_core::HostnameProbe::new(Duration::from_secs(2)).unwrap();

    let answers =
        verify_answers(&client, &host("app.example.com"), &[body, redirect, closed]).await;

    let loopback = ip("127.0.0.1");
    assert_eq!(
        answers,
        vec![
            (
                loopback,
                ployz_core::VerifyAnswer::Answered {
                    status: 200,
                    location: String::new(),
                    body: "0123456789abcdef0123456789abcdef".into(),
                }
            ),
            (
                loopback,
                ployz_core::VerifyAnswer::Answered {
                    status: 301,
                    location: "https://app.example.com/.ployz-verify".into(),
                    body: String::new(),
                }
            ),
            (loopback, ployz_core::VerifyAnswer::NoAnswer),
        ]
    );
}

/// One canned HTTP/1.1 response on a fresh loopback port.
fn serve_once(status: &'static str, headers: &'static str, body: &'static str) -> SocketAddr {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 1024];
        let _ = stream.read(&mut request);
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    address
}

fn machine_id(seed: &str) -> MachineId {
    MachineId::parse(seed.repeat(32)).unwrap()
}

fn host(name: &str) -> IngressHost {
    IngressHost::parse(name).unwrap()
}

fn ip(value: &str) -> IpAddr {
    value.parse().unwrap()
}

fn socket(value: &str) -> SocketAddr {
    SocketAddr::new(ip(value), 80)
}

fn machine_with_endpoint(seed: &str, address: &str) -> Machine {
    serde_json::from_value(json!({
        "id": seed.repeat(32),
        "name": format!("machine-{seed}"),
        "subnet": "10.210.1.0/24",
        "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        "public_key": vec![3; 32],
        "waypost_key": vec![4; 32],
        "advertised_endpoints": [format!("{address}:{MACHINE_API_PORT}")],
    }))
    .unwrap()
}

fn observation(
    suffix: u8,
    service_name: &str,
    ports: Vec<PortPublication>,
) -> ContainerObservation {
    let service_id = ServiceId::parse(format!("{suffix:x}").repeat(32)).unwrap();
    let service_name = ServiceName::parse(service_name).unwrap();
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": service_id,
        "name": service_name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "example.test/image", "pull_policy": "missing" },
        "ports": ports,
    }))
    .unwrap();
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap(),
        display_name: format!("{service_name}-{suffix}"),
        created_at_unix_nanos: 0,
        machine_id: MachineId::parse("a".repeat(32)).unwrap(),
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: Some(ContainerAddress([10, 210, 1, 2].into())),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}
