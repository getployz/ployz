//! What Caddy dials from a kept route (#3682), and the route it leaves unchanged.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    Admission, ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
    ContainerRuntimeObservation, CopyRotation, DeploymentLogId, HealthObservation, HttpProtocol,
    IngressHost, Machine, MachineId, MachineName, Namespace, PortPublication, ProxyRoutes,
    ResolvedServiceSpec, ServiceContainer, WireGuardPublicKey, proxy_routes, service_containers,
};
use serde_json::json;

use crate::ingress::projection::{acked_copies, next_pass};
use ployz_core::reach::Reach;

pub(super) fn machine(id: char) -> MachineId {
    MachineId::parse(id.to_string().repeat(32)).unwrap()
}

pub(super) fn local() -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: machine('a'),
        name: MachineName::parse("node-a").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        waypost_key: crate::machine::test_support::WAYPOST_SECRET.public_key(),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

pub(super) fn copy(suffix: u8, machine: MachineId, rotation: CopyRotation) -> ContainerObservation {
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": "a".repeat(32),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "example.test/image", "pull_policy": "missing" },
        "ports": [PortPublication::Ingress {
            hostname: IngressHost::parse("api.example").unwrap(),
            load_balancer_port: 80.try_into().unwrap(),
            container_port: 80.try_into().unwrap(),
            http_protocol: HttpProtocol::Http,
            login: None,
        }],
    }))
    .unwrap();
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: Some(rotation),
        r#gen: None,
        container_id: ContainerId::parse(format!("{suffix:x}").repeat(64)).unwrap(),
        display_name: format!("api-{suffix}"),
        created_at_unix_nanos: 0,
        machine_id: machine,
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: healthy(),
        effective_healthcheck: None,
        resolved_spec,
        address: Some(ContainerAddress([10, 210, suffix, 2].into())),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: Some(Admission::Signed),
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

fn healthy() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: HealthObservation::Healthy,
    }
}

/// How a copy reads once a stop has withdrawn it, before the stop itself.
fn withdrawn() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: HealthObservation::Stopping,
    }
}

fn exited() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Exited { code: 137 }
}

fn observed(
    mut copy: ContainerObservation,
    runtime: ContainerRuntimeObservation,
) -> ContainerObservation {
    copy.try_update(|parts| parts.runtime = runtime).unwrap();
    copy
}

/// One proxy pass carrying `routed`.
struct Pass {
    routes: ProxyRoutes,
    dialed: Option<BTreeSet<u8>>,
    acked: BTreeSet<ContainerId>,
}

fn pass(
    copies: impl IntoIterator<Item = ContainerObservation>,
    down: &[MachineId],
    routed: &ProxyRoutes,
) -> Pass {
    pass_beside(copies, &BTreeSet::new(), down, routed)
}

fn pass_beside(
    copies: impl IntoIterator<Item = ContainerObservation>,
    incomplete: &BTreeSet<ContainerId>,
    down: &[MachineId],
    routed: &ProxyRoutes,
) -> Pass {
    let containers: Vec<ServiceContainer> = service_containers(copies);
    // The helper marks any Machine Down, even the projection's own, which `Reach` never does.
    let mut reach = Reach::new(machine('f'));
    reach.update_down(down.iter().copied().collect());
    reach.keep(routed.clone());
    let (routes, projection) =
        next_pass(&local(), &containers, incomplete, &BTreeMap::new(), &reach);
    let dialed = projection
        .sites
        .iter()
        .find(|site| site.hostname.as_str() == "api.example")
        .and_then(|site| site.route(HttpProtocol::Http))
        .map(|endpoints| {
            endpoints
                .iter()
                .map(|endpoint| endpoint.address.0.octets()[2])
                .collect()
        });
    let acked = acked_copies(&projection, &routes)
        .into_values()
        .flatten()
        .collect();
    Pass {
        routes,
        dialed,
        acked,
    }
}

fn routed_ids(routes: &ProxyRoutes) -> BTreeSet<u8> {
    routes
        .values()
        .flatten()
        .map(|serving| serving.address().0.octets()[2])
        .collect()
}

fn first_routed() -> ProxyRoutes {
    pass(
        [copy(1, machine('a'), CopyRotation::In)],
        &[],
        &ProxyRoutes::new(),
    )
    .routes
}

#[test]
fn a_volume_moves_sole_copy_leaves_caddy_and_its_ack_once_withdrawn_but_stays_routed() {
    let routed = first_routed();

    let mut carried = routed;
    for runtime in [withdrawn(), exited()] {
        let next = pass(
            [observed(
                copy(1, machine('a'), CopyRotation::In),
                runtime.clone(),
            )],
            &[],
            &carried,
        );

        assert_eq!(next.dialed, Some(BTreeSet::new()), "{runtime}");
        assert_eq!(routed_ids(&next.routes), BTreeSet::from([1]), "{runtime}");
        assert!(next.acked.is_empty(), "{runtime}");
        carried = next.routes;
    }

    let moved = pass(
        [
            observed(copy(1, machine('a'), CopyRotation::In), exited()),
            copy(2, machine('b'), CopyRotation::In),
        ],
        &[],
        &carried,
    );
    assert_eq!(moved.dialed, Some(BTreeSet::from([2])));
    assert_eq!(routed_ids(&moved.routes), BTreeSet::from([2]));
}

#[test]
fn a_new_copy_without_the_hostname_acks_its_route_while_the_old_copy_still_publishes_it() {
    let mut unpublished = copy(2, machine('b'), CopyRotation::In);
    unpublished
        .try_update(|parts| parts.resolved_spec.ports.clear())
        .unwrap();
    let next = pass(
        [copy(1, machine('a'), CopyRotation::In), unpublished],
        &[],
        &first_routed(),
    );

    assert_eq!(next.dialed, Some(BTreeSet::from([1])));
    assert_eq!(
        next.acked
            .iter()
            .map(|id| id.as_str().chars().next().unwrap())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(['1', '2'])
    );
}

#[test]
fn a_service_taking_over_a_hostname_its_old_owner_still_publishes_acks_its_route() {
    let mut receiver = copy(2, machine('b'), CopyRotation::In);
    receiver
        .try_update(|parts| {
            parts.created_at_unix_nanos = 1;
            parts.resolved_spec.service_id = "b".repeat(32).parse().unwrap();
            parts.resolved_spec.name = "web".parse().unwrap();
        })
        .unwrap();
    let next = pass(
        [copy(1, machine('a'), CopyRotation::In), receiver],
        &[],
        &first_routed(),
    );

    assert_eq!(next.dialed, Some(BTreeSet::from([1])));
    assert_eq!(
        next.acked
            .iter()
            .map(|id| id.as_str().chars().next().unwrap())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(['1', '2'])
    );
}

#[test]
fn a_released_withdrawal_puts_the_copy_back_in_caddy() {
    let withdrawn = pass(
        [observed(
            copy(1, machine('a'), CopyRotation::In),
            withdrawn(),
        )],
        &[],
        &first_routed(),
    );
    assert_eq!(withdrawn.dialed, Some(BTreeSet::new()));

    let released = pass(
        [copy(1, machine('a'), CopyRotation::In)],
        &[],
        &withdrawn.routes,
    );

    assert_eq!(released.dialed, Some(BTreeSet::from([1])));
}

#[test]
fn a_kept_copy_that_runs_again_is_back_in_caddy() {
    let stopped = pass(
        [
            observed(copy(1, machine('a'), CopyRotation::Out), exited()),
            observed(copy(2, machine('b'), CopyRotation::In), exited()),
        ],
        &[],
        &first_routed(),
    );
    assert_eq!(stopped.dialed, Some(BTreeSet::new()));

    let running = pass(
        [
            copy(1, machine('a'), CopyRotation::Out),
            observed(copy(2, machine('b'), CopyRotation::In), exited()),
        ],
        &[],
        &stopped.routes,
    );

    assert_eq!(running.dialed, Some(BTreeSet::from([1])));
}

#[test]
fn a_running_out_copy_stays_in_caddy_while_its_in_sibling_exits() {
    let next = pass(
        [
            copy(1, machine('a'), CopyRotation::Out),
            observed(copy(2, machine('b'), CopyRotation::In), exited()),
        ],
        &[],
        &first_routed(),
    );

    assert_eq!(next.dialed, Some(BTreeSet::from([1])));
}

#[test]
fn a_stopped_copy_on_a_down_machine_stays_in_caddy() {
    let next = pass(
        [observed(copy(1, machine('a'), CopyRotation::In), exited())],
        &[machine('a')],
        &first_routed(),
    );

    assert_eq!(next.dialed, Some(BTreeSet::from([1])));
}

#[test]
fn a_routed_copy_whose_observation_is_incomplete_stays_in_caddy() {
    let routed = copy(1, machine('a'), CopyRotation::In).container_id;
    let next = pass_beside(
        [copy(2, machine('b'), CopyRotation::Pending)],
        &BTreeSet::from([routed]),
        &[],
        &first_routed(),
    );

    assert_eq!(next.dialed, Some(BTreeSet::from([1])));
}

#[test]
fn a_carried_copy_whose_observation_is_deleted_never_comes_back_into_the_route() {
    let entering = copy(2, machine('b'), CopyRotation::Pending);
    let carried = pass(
        [copy(1, machine('a'), CopyRotation::In), entering.clone()],
        &[machine('a')],
        &first_routed(),
    );
    assert_eq!(carried.dialed, Some(BTreeSet::from([1])));

    let mut routes = carried.routes;
    for _ in 0..2 {
        let next = pass([entering.clone()], &[machine('a')], &routes);
        assert_eq!(routed_ids(&next.routes), BTreeSet::new());
        assert_eq!(next.dialed, Some(BTreeSet::new()));
        routes = next.routes;
    }
}

#[test]
fn an_unsigned_copy_publishes_no_hostname_and_is_never_acked() {
    for admission in [None, Some(Admission::Free)] {
        let mut unsigned = copy(1, machine('a'), CopyRotation::In);
        unsigned
            .try_update(|parts| parts.admission = admission)
            .unwrap();

        let (routes, projection) = next_pass(
            &local(),
            &service_containers([unsigned]),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &Reach::new(machine('a')),
        );

        assert!(routes.is_empty(), "{admission:?} {routes:?}");
        assert!(acked_copies(&projection, &routes).is_empty());
        assert!(
            projection
                .sites
                .iter()
                .all(|site| site.hostname.as_str() != "api.example"),
            "{admission:?} {:?}",
            projection.sites
        );
    }
}

#[test]
fn a_stale_scan_keeps_the_healthy_copies_already_serving_beside_another_owner() {
    let a = machine('a');
    let b = machine('b');
    let mut reach = Reach::new(a);
    let known = service_containers([copy(1, a, CopyRotation::In), copy(2, b, CopyRotation::In)]);
    let current = reach.pass(&known, &BTreeSet::new(), &BTreeSet::new());
    let serving = routed_ids(&current.reachable);
    assert_eq!(serving.len(), 2);
    reach.keep(current.routes);

    let latest = service_containers([
        copy(1, a, CopyRotation::In),
        copy(2, b, CopyRotation::In),
        copy(3, b, CopyRotation::In),
    ]);
    let stale = reach.pass(&latest, &BTreeSet::new(), &BTreeSet::from([b]));
    assert_eq!(routed_ids(&stale.reachable), serving);
    reach.keep(stale.routes);
    let fresh = reach.pass(&latest, &BTreeSet::new(), &BTreeSet::new());
    assert_eq!(routed_ids(&fresh.reachable).len(), 3);
    reach.update_down(BTreeSet::from([b]));
    let lost = reach.pass(&latest, &BTreeSet::new(), &BTreeSet::from([b]));
    assert_eq!(routed_ids(&lost.reachable).len(), 1);
}

/// A copy whose service path has no result stays carried, but a client reaches it only
/// while no copy on a measured Machine can serve.
#[test]
fn an_unmeasured_copy_yields_to_a_measured_one_and_is_the_last_route_without_one() {
    let [a, b, c] = [machine('a'), machine('b'), machine('c')];
    let here = copy(1, a, CopyRotation::In);
    let there = copy(2, b, CopyRotation::In);
    let other = copy(3, c, CopyRotation::In);
    let mut reach = Reach::new(a);
    let mut step =
        |copies: &[&ContainerObservation], stale: &[MachineId], unmeasured: &[MachineId]| {
            let containers = service_containers(copies.iter().map(|copy| (*copy).clone()));
            reach.update_unmeasured(unmeasured.iter().copied().collect());
            let pass = reach.pass(
                &containers,
                &BTreeSet::new(),
                &stale.iter().chain(unmeasured).copied().collect(),
            );
            let seen = (routed_ids(&pass.routes), routed_ids(&pass.reachable));
            reach.keep(pass.routes);
            seen
        };
    let ids = |ids: &[u8]| ids.iter().copied().collect::<BTreeSet<_>>();

    assert_eq!(
        step(&[&here, &there], &[], &[]),
        (ids(&[1, 2]), ids(&[1, 2]))
    );
    // B's probe could not be sent: its copy stays carried while A's serves.
    assert_eq!(step(&[&here, &there], &[], &[b]), (ids(&[1, 2]), ids(&[1])));
    assert_eq!(step(&[&here, &there], &[], &[b]), (ids(&[1, 2]), ids(&[1])));
    // A's copy is withdrawn: B's carried copy is the last route.
    let stopping = observed(here.clone(), withdrawn());
    assert_eq!(step(&[&stopping, &there], &[], &[b]).1, ids(&[2]));
    // A round trip to B lets it serve beside A again.
    assert_eq!(
        step(&[&here, &there], &[], &[]),
        (ids(&[1, 2]), ids(&[1, 2]))
    );
    // A stale scan over a working path keeps B's carried copy serving.
    assert_eq!(
        step(&[&here, &there], &[b], &[]),
        (ids(&[1, 2]), ids(&[1, 2]))
    );
    // The measured alternative is remote.
    assert_eq!(step(&[&there, &other], &[], &[]).1, ids(&[2, 3]));
    assert_eq!(
        step(&[&there, &other], &[], &[b]),
        (ids(&[2, 3]), ids(&[3]))
    );
    // With no measured alternative, B's copy is the last route.
    assert_eq!(step(&[&there], &[], &[b]), (ids(&[2]), ids(&[2])));
    // No result never starts a route: C's copy left the view, so nothing carries it.
    assert_eq!(step(&[&other], &[], &[c]), (ids(&[]), ids(&[])));
    assert_eq!(step(&[&here, &other], &[], &[c]), (ids(&[1]), ids(&[1])));
}

#[test]
fn a_proxy_that_never_routed_a_service_starts_no_route_through_a_down_machine() {
    let fresh = pass(
        [copy(1, machine('a'), CopyRotation::In)],
        &[machine('a')],
        &ProxyRoutes::new(),
    );

    assert_eq!(routed_ids(&fresh.routes), BTreeSet::new());
    assert_eq!(fresh.dialed, Some(BTreeSet::new()));
    assert!(fresh.acked.is_empty());

    let still_down = pass(
        [copy(1, machine('a'), CopyRotation::In)],
        &[machine('a')],
        &fresh.routes,
    );
    assert_eq!(routed_ids(&still_down.routes), BTreeSet::new());
    assert!(still_down.acked.is_empty());
}

#[test]
fn a_carried_copy_whose_id_now_reads_elsewhere_leaves_caddy_and_its_ack() {
    let entering = copy(2, machine('b'), CopyRotation::Pending);
    let out = |update: fn(&mut ployz_core::ContainerObservationParts)| {
        let mut copy = copy(1, machine('a'), CopyRotation::Out);
        copy.try_update(update).unwrap();
        copy
    };
    let kept = pass([out(|_| {}), entering.clone()], &[], &first_routed());
    assert_eq!(kept.dialed, Some(BTreeSet::from([1])));

    for reused in [
        out(|parts| parts.machine_id = machine('c')),
        out(|parts| parts.address = Some(ContainerAddress([10, 210, 9, 2].into()))),
        out(|parts| parts.resolved_spec.name = "web".parse().unwrap()),
        out(|parts| parts.admission = Some(Admission::Free)),
        out(|parts| parts.resolved_spec.ports.clear()),
    ] {
        let next = pass([reused.clone(), entering.clone()], &[], &first_routed());
        assert_eq!(routed_ids(&next.routes), BTreeSet::new(), "{reused:?}");
        assert!(next.acked.is_empty(), "{reused:?}");
        assert_ne!(next.dialed, Some(BTreeSet::from([1])), "{reused:?}");
    }
}

/// `next_pass` returns exactly the route [`proxy_routes`] carries, unfiltered, for
/// every rotation and runtime of two copies across passes.
#[test]
fn caddys_filter_never_changes_the_carried_route_or_its_acks() {
    let rotations = [
        CopyRotation::In,
        CopyRotation::Out,
        CopyRotation::Pending,
        CopyRotation::Held(DeploymentLogId::parse("run").unwrap()),
    ];
    let runtimes = [
        healthy(),
        withdrawn(),
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Unhealthy,
        },
        ContainerRuntimeObservation::Created,
        ContainerRuntimeObservation::Restarting,
        ContainerRuntimeObservation::Paused,
        exited(),
        ContainerRuntimeObservation::Dead,
    ];
    let states: Vec<(CopyRotation, ContainerRuntimeObservation)> = rotations
        .iter()
        .flat_map(|rotation| {
            runtimes
                .iter()
                .map(move |runtime| (rotation.clone(), runtime.clone()))
        })
        .collect();
    let copies = |first: &(CopyRotation, ContainerRuntimeObservation),
                  second: &(CopyRotation, ContainerRuntimeObservation)| {
        [
            observed(copy(1, machine('a'), first.0.clone()), first.1.clone()),
            observed(copy(2, machine('b'), second.0.clone()), second.1.clone()),
        ]
    };
    let unfiltered =
        |copies: [ContainerObservation; 2], down: &[MachineId], routed: &ProxyRoutes| {
            let containers = service_containers(copies);
            proxy_routes(&containers, |machine| down.contains(machine), routed)
        };
    let start = pass(
        [
            copy(1, machine('a'), CopyRotation::In),
            copy(2, machine('b'), CopyRotation::In),
        ],
        &[],
        &ProxyRoutes::new(),
    )
    .routes;
    for down in [&[][..], &[machine('b')][..]] {
        for first in &states {
            for second in &states {
                let mut filtered = start.clone();
                let mut plain = start.clone();
                for state in [copies(first, second), copies(second, first)] {
                    filtered = pass(state.clone(), down, &filtered).routes;
                    plain = unfiltered(state, down, &plain);
                    assert_eq!(filtered, plain, "{first:?} {second:?} down {down:?}");
                }
            }
        }
    }
}

#[path = "../caddy_tests/trace.rs"]
mod trace;

#[test]
fn a_renamed_copy_serves_the_hostname_its_service_owns() {
    // The old copy routes as api, its replacement under a new name as api2: one Service.
    let old = copy(1, machine('a'), CopyRotation::In);
    let mut renamed = copy(2, machine('a'), CopyRotation::In);
    renamed
        .try_update(|parts| {
            parts.created_at_unix_nanos = 1;
            parts.resolved_spec.name = ployz_core::ServiceName::parse("api2").unwrap();
        })
        .unwrap();
    let ids = BTreeSet::from([old.container_id, renamed.container_id]);

    let pass = pass([old, renamed], &[], &ProxyRoutes::new());

    assert_eq!(
        pass.dialed,
        Some(BTreeSet::from([1, 2])),
        "the renamed copy is left out of the site its Service owns"
    );
    // Each copy is acked under the name it routes as, so a Deploy waiting on the renamed
    // copy's routes hears it.
    assert_eq!(pass.acked, ids);
}

#[test]
fn a_dead_leftover_of_another_service_never_takes_a_live_services_hostname() {
    // An older copy of another Service under the same name and hostname, Out and exited,
    // beside the live Service's In copy.
    let mut leftover = observed(copy(1, machine('a'), CopyRotation::Out), exited());
    leftover
        .try_update(|parts| {
            parts.resolved_spec.service_id = ployz_core::ServiceId::parse("b".repeat(32)).unwrap();
        })
        .unwrap();
    let mut live = copy(2, machine('a'), CopyRotation::In);
    live.try_update(|parts| parts.created_at_unix_nanos = 5)
        .unwrap();

    let pass = pass([leftover, live], &[], &ProxyRoutes::new());

    assert_eq!(pass.dialed, Some(BTreeSet::from([2])));
}
