mod rule_f {
    use std::collections::{BTreeMap, BTreeSet};

    use ployz_core::{
        ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
        ContainerRuntimeObservation, CopyRotation, DeploymentLogId, HealthObservation, MachineId,
        Namespace, ProxyRoutes, QualifiedService, ResolvedServiceSpec, ServiceContainer,
        proxy_routes, service_containers,
    };
    use serde_json::json;

    fn machine(id: char) -> MachineId {
        MachineId::parse(id.to_string().repeat(32)).unwrap()
    }

    fn copy(suffix: u8, machine: MachineId, rotation: CopyRotation) -> ContainerObservation {
        let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
            "service_id": "a".repeat(32),
            "name": "api",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "example.test/image", "pull_policy": "missing" },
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
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            effective_healthcheck: None,
            resolved_spec,
            address: Some(ContainerAddress([10, 210, suffix, 2].into())),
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

    fn api() -> QualifiedService {
        QualifiedService::parse("app/api").unwrap()
    }

    fn held() -> CopyRotation {
        CopyRotation::Held(DeploymentLogId::parse("run").unwrap())
    }

    fn exited(copy: ContainerObservation) -> ContainerObservation {
        observed(copy, ContainerRuntimeObservation::Exited { code: 1 })
    }

    fn observed(
        mut copy: ContainerObservation,
        runtime: ContainerRuntimeObservation,
    ) -> ContainerObservation {
        copy.try_update(|parts| parts.runtime = runtime).unwrap();
        copy
    }

    fn next(
        copies: impl IntoIterator<Item = ContainerObservation>,
        down: &[MachineId],
        current: &ProxyRoutes,
    ) -> ProxyRoutes {
        let containers: Vec<ServiceContainer> = service_containers(copies);
        proxy_routes(&containers, |machine| down.contains(machine), current)
    }

    fn routed(copies: impl IntoIterator<Item = ContainerObservation>) -> ProxyRoutes {
        next(copies, &[], &ProxyRoutes::new())
    }

    fn ids(routes: &ProxyRoutes) -> Option<BTreeSet<u8>> {
        routes.get(&api()).map(|route| {
            route
                .iter()
                .map(|serving| serving.address().0.octets()[2])
                .collect()
        })
    }

    #[test]
    fn a_pending_copy_keeps_the_route_while_the_rest_are_out() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        let routes = next(
            [
                copy(1, machine('a'), CopyRotation::Out),
                copy(2, machine('b'), CopyRotation::Pending),
            ],
            &[],
            &current,
        );

        assert_eq!(ids(&routes), Some(BTreeSet::from([1])));
    }

    #[test]
    fn an_out_copy_that_exits_and_recovers_stays_routed_beside_an_exited_in_sibling() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);
        let while_running = next(
            [
                copy(1, machine('a'), CopyRotation::Out),
                exited(copy(2, machine('b'), CopyRotation::In)),
            ],
            &[],
            &current,
        );
        let while_exited = next(
            [
                exited(copy(1, machine('a'), CopyRotation::Out)),
                exited(copy(2, machine('b'), CopyRotation::In)),
            ],
            &[],
            &while_running,
        );

        let recovered = next(
            [
                copy(1, machine('a'), CopyRotation::Out),
                exited(copy(2, machine('b'), CopyRotation::In)),
            ],
            &[],
            &while_exited,
        );

        assert_eq!(ids(&recovered), Some(BTreeSet::from([1])));
    }

    #[test]
    fn an_out_copy_in_any_runtime_keeps_the_route_beside_an_exited_in_sibling() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        for runtime in runtimes() {
            let routes = next(
                [
                    observed(copy(1, machine('a'), CopyRotation::Out), runtime.clone()),
                    exited(copy(2, machine('b'), CopyRotation::In)),
                ],
                &[],
                &current,
            );

            assert_eq!(ids(&routes), Some(BTreeSet::from([1])), "{runtime}");
        }
        let unobserved = next(
            [exited(copy(2, machine('b'), CopyRotation::In))],
            &[],
            &current,
        );
        assert_eq!(ids(&unobserved), Some(BTreeSet::from([1])));
    }

    #[test]
    fn every_copy_out_in_any_runtime_routes_nothing() {
        let first = copy(1, machine('a'), CopyRotation::In);
        let second = copy(2, machine('b'), CopyRotation::In);

        for current in [
            routed([first.clone()]),
            routed([second.clone()]),
            routed([first, second]),
        ] {
            for runtime in runtimes() {
                let routes = next(
                    [
                        observed(copy(1, machine('a'), CopyRotation::Out), runtime.clone()),
                        exited(copy(2, machine('b'), CopyRotation::Out)),
                    ],
                    &[],
                    &current,
                );

                assert_eq!(ids(&routes), Some(BTreeSet::new()), "{runtime}");
            }
        }
    }

    fn runtimes() -> [ContainerRuntimeObservation; 8] {
        [
            ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            ContainerRuntimeObservation::Created,
            ContainerRuntimeObservation::Restarting,
            ContainerRuntimeObservation::Paused,
            ContainerRuntimeObservation::Exited { code: 1 },
            ContainerRuntimeObservation::Removing,
            ContainerRuntimeObservation::Dead,
            ContainerRuntimeObservation::Unknown {
                raw: json!("future"),
            },
        ]
    }

    #[test]
    fn an_in_copy_on_a_down_machine_keeps_the_current_route() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        let routes = next(
            [copy(1, machine('a'), CopyRotation::In)],
            &[machine('a')],
            &current,
        );

        assert_eq!(ids(&routes), Some(BTreeSet::from([1])));
    }

    #[test]
    fn a_down_machine_leaves_the_route_while_another_copy_serves() {
        let current = routed([
            copy(1, machine('a'), CopyRotation::In),
            copy(2, machine('b'), CopyRotation::In),
        ]);

        let routes = next(
            [
                copy(1, machine('a'), CopyRotation::In),
                copy(2, machine('b'), CopyRotation::In),
            ],
            &[machine('a')],
            &current,
        );

        assert_eq!(ids(&routes), Some(BTreeSet::from([2])));
    }

    #[test]
    fn a_restarted_proxy_waits_for_a_private_path_before_adding_a_route() {
        let routes = next(
            [copy(1, machine('a'), CopyRotation::In)],
            &[machine('a')],
            &ProxyRoutes::new(),
        );

        assert_eq!(ids(&routes), Some(BTreeSet::new()));
    }

    #[test]
    fn a_held_copy_is_never_a_candidate_and_does_not_count_as_entering() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        let only_held = next([copy(1, machine('a'), held())], &[], &current);
        assert_eq!(ids(&only_held), Some(BTreeSet::new()));

        let beside_in = next(
            [
                copy(1, machine('a'), held()),
                copy(2, machine('b'), CopyRotation::In),
            ],
            &[],
            &current,
        );
        assert_eq!(ids(&beside_in), Some(BTreeSet::from([2])));
    }

    #[test]
    fn a_held_copy_leaves_the_route_while_new_copies_are_pending() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        let routes = next(
            [
                copy(1, machine('a'), held()),
                copy(2, machine('b'), CopyRotation::Pending),
                copy(3, machine('c'), CopyRotation::Pending),
            ],
            &[],
            &current,
        );

        assert_eq!(ids(&routes), Some(BTreeSet::new()));
    }

    #[test]
    fn a_held_copy_leaves_the_route_while_a_routed_copy_is_out_of_view() {
        let current = routed([
            copy(1, machine('a'), CopyRotation::In),
            copy(2, machine('b'), CopyRotation::In),
        ]);

        let routes = next([copy(1, machine('a'), held())], &[], &current);

        assert_eq!(ids(&routes), Some(BTreeSet::from([2])));
    }

    #[test]
    fn a_routed_copy_out_of_view_keeps_the_route() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        let routes = next([copy(2, machine('b'), CopyRotation::Out)], &[], &current);

        assert_eq!(ids(&routes), Some(BTreeSet::from([1])));
    }

    #[test]
    fn a_service_with_no_observed_copy_has_no_route() {
        let current = routed([copy(1, machine('a'), CopyRotation::In)]);

        let routes = next([], &[], &current);

        assert_eq!(ids(&routes), None);
    }
}

#[path = "ingress_tests/publisher.rs"]
mod publisher;
#[path = "ingress_tests/reachable.rs"]
mod reachable;
#[test]
fn the_access_log_is_in_the_runtime_mount_under_the_run_dir() {
    assert_eq!(
        super::access_log_path(std::path::Path::new("/run/ployz")),
        std::path::Path::new("/run/ployz/ingress/requests/access.log")
    );
}
