use ployz_core::{MachineId, RequestedServiceSpec};

use super::*;
use crate::deploy::ObservationKind;

#[test]
fn deploy_warning_display_is_the_cli_line_body() {
    let spec: RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": "web",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "nginx", "pull_policy": "missing" },
        "ports": [{
            "mode": "ingress",
            "hostname": "app.example.com",
            "load_balancer_port": 443,
            "container_port": 8080,
            "http_protocol": "https"
        }]
    }))
    .unwrap();
    let warning = crate::dns::ingress_dns_warnings(
        [&spec],
        &["192.0.2.1".parse().unwrap()],
        None,
        false,
        |_| ployz_core::HostnameVerdict::Refused(ployz_core::Refusal::DoesNotResolve),
    )
    .into_iter()
    .map(DeployWarning::from)
    .next()
    .expect("unresolved Ingress Hostname warns");
    assert_eq!(
        warning.to_string(),
        "app.example.com does not resolve. Add a DNS record pointing at 192.0.2.1. A certificate cannot be issued until then."
    );
    assert_eq!(
        DeployWarning::ObservationOmitted {
            gap: None,
            kind: ObservationKind::Volume,
            machine_id: MachineId::parse("c".repeat(32)).unwrap(),
        }
        .to_string(),
        format!(
            "volume observation omitted {}",
            MachineId::parse("c".repeat(32)).unwrap()
        )
    );
    assert_eq!(
        DeployWarning::ObserverRelativeHostnameConflict.to_string(),
        "Some Server observations are incomplete, so hostname conflicts weren't fully checked. Resolve the observation warnings, then deploy again."
    );
    assert_eq!(
        serde_json::to_value(DeployWarning::ObserverRelativeHostnameConflict).unwrap(),
        serde_json::json!({"type": "observer_relative_hostname_conflict"})
    );
}

mod fleet_plans {
    use std::collections::{BTreeMap, BTreeSet};

    use ployz_core::{
        AdmittedPrune, CopyRotation, DeployIntent, MachineId, MachineName, Namespace, PlanOptions,
        PruneRefusal, PruneScope, RemoveContainerPurpose, RequestedServiceSpec,
    };
    use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, Scenario, container_id};
    use serde_json::{Value, json};

    use crate::deploy::{DeployOperation, DeployPlan, DeployWarning, ObservationKind};

    const SERVICES: [&str; 3] = ["web", "api", "worker"];

    fn fleet(servers: usize, homes: &BTreeMap<String, MachineId>) -> FleetFile {
        let machines = (0..servers)
            .map(|index| {
                let id = MachineId::parse(format!("{:032x}", index + 1)).unwrap();
                let mut containers = vec![json!({
                    "id": format!("m{index}-other"), "namespace": "other",
                    "service": "other", "image": "other:1", "state": "running",
                })];
                for (service, _) in homes.iter().filter(|(_, home)| **home == id) {
                    containers.push(json!({
                        "id": format!("m{index}-{service}"), "namespace": "shop",
                        "service": service, "image": format!("{service}:1"), "state": "running",
                        "rotation": "in",
                    }));
                }
                if index == 1 && !homes.is_empty() {
                    containers.push(json!({
                        "id": "m1-old", "namespace": "shop",
                        "service": "old", "image": "old:1", "state": "running",
                        "rotation": "in",
                    }));
                }
                json!({
                    "name": format!("m{index}"), "id": id,
                    "version": "0.4.0", "online": true, "containers": containers,
                })
            })
            .collect::<Vec<_>>();
        serde_json::from_value(json!({ "machines": machines })).unwrap()
    }

    async fn homes(servers: usize) -> BTreeMap<String, MachineId> {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(
            fleet(servers, &BTreeMap::new()),
            Scenario::default(),
            sockets.path(),
            None,
        )
        .unwrap();
        plan(&fleet, &intent(AdmittedPrune::Unbound))
            .await
            .operations()
            .iter()
            .filter_map(|operation| {
                let DeployOperation::RunContainer {
                    machine_id, spec, ..
                } = operation
                else {
                    return None;
                };
                Some((spec.name.to_string(), *machine_id))
            })
            .collect()
    }

    async fn redeploy(
        servers: usize,
        scenario: Value,
        intent: DeployIntent,
    ) -> (DeployPlan, std::time::Duration) {
        let homes = homes(servers).await;
        assert_eq!(homes.len(), 3);
        plan_on(fleet(servers, &homes), scenario, &intent).await
    }

    async fn plan_on(
        file: FleetFile,
        scenario: Value,
        intent: &DeployIntent,
    ) -> (DeployPlan, std::time::Duration) {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(
            file,
            serde_json::from_value(scenario).unwrap(),
            sockets.path(),
            None,
        )
        .unwrap();
        let started = std::time::Instant::now();
        let plan = plan(&fleet, intent).await;
        (plan, started.elapsed())
    }

    fn intent(admitted: AdmittedPrune) -> DeployIntent {
        let specs = SERVICES
            .iter()
            .map(|service| {
                serde_json::from_value::<RequestedServiceSpec>(json!({
                    "name": service,
                    "mode": { "mode": "replicated", "replicas": 1 },
                    "container": { "image": format!("{service}:2"), "pull_policy": "missing" },
                }))
                .unwrap()
            })
            .collect::<Vec<_>>();
        let mut intent = DeployIntent::apply_all(
            Namespace::parse("shop").unwrap(),
            &specs,
            PlanOptions::default(),
        );
        intent.options.admitted_prune = admitted;
        intent
    }

    async fn plan(fleet: &FakeFleet, intent: &DeployIntent) -> DeployPlan {
        let mut client = entry(fleet).await;
        let machines = client.machines().await.unwrap();
        super::plan_namespace(&mut client, intent, machines)
            .await
            .unwrap()
    }

    async fn entry(fleet: &FakeFleet) -> crate::connect::Client {
        let socket = fleet.socket(&MachineName::parse("m0").unwrap()).unwrap();
        crate::connect::connect_selected_with(
            crate::context::SelectedConnections {
                source: crate::context::ConnectionSource::Direct,
                connections: vec![crate::context::Connection::unix(socket).unwrap()],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
        .await
        .unwrap()
    }

    fn replaced(plan: &DeployPlan) -> usize {
        plan.operations()
            .iter()
            .filter(|operation| matches!(operation, DeployOperation::ReplaceContainer(_)))
            .count()
    }

    fn retired(plan: &DeployPlan) -> Vec<ployz_core::ContainerId> {
        plan.operations()
            .iter()
            .filter_map(|operation| {
                let DeployOperation::RemoveContainer {
                    container_id,
                    purpose: RemoveContainerPurpose::Retire,
                    ..
                } = operation
                else {
                    return None;
                };
                Some(*container_id)
            })
            .collect()
    }

    #[tokio::test]
    async fn a_redeploy_on_256_servers_prunes_the_old_service() {
        let (plan, _) = redeploy(256, json!({}), intent(AdmittedPrune::Unbound)).await;

        assert_eq!(replaced(&plan), 3);
        assert_eq!(
            plan.preview().prune_refusal,
            None,
            "{:?}",
            plan.preview().warnings
        );
        assert_eq!(retired(&plan), [container_id("m1-old")]);
    }

    #[tokio::test]
    async fn a_silent_server_skips_the_prune_without_holding_the_plan() {
        let stalled = json!({"faults": [
            {"fault": "stall", "machine": "m7", "command": "list_containers"},
        ]});
        let (plan, took) = redeploy(8, stalled.clone(), intent(AdmittedPrune::Unbound)).await;

        assert!(took < crate::connect::TARGET_RPC_TIMEOUT, "{took:?}");
        assert_eq!(replaced(&plan), 3);
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(retired(&plan).is_empty());

        let only_names_m7 = |plan: &DeployPlan| {
            let warnings = &plan.preview().warnings;
            assert!(
                warnings
                    .iter()
                    .any(|warning| warning.to_string().contains("on Server m7")),
                "{warnings:?}"
            );
            assert!(
                warnings
                    .iter()
                    .all(|warning| warning.observation_gap().is_none()),
                "the rollout isn't partial: {warnings:?}"
            );
        };
        only_names_m7(&plan);

        let mut keep = intent(AdmittedPrune::Unbound);
        keep.options.prune = PruneScope::Removals;
        let (plan, took) = redeploy(8, stalled, keep).await;
        assert!(took < crate::connect::TARGET_RPC_TIMEOUT, "{took:?}");
        assert_eq!(replaced(&plan), 3);
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::RemovalsOnly)
        );
        assert!(
            plan.preview()
                .warnings
                .iter()
                .any(|warning| matches!(warning, DeployWarning::NotInStore { service } if service.name.as_str() == "old"))
        );
        only_names_m7(&plan);
    }

    fn delayed_once() -> Value {
        json!({"faults": [
            {"fault": "stall", "machine": "m7", "command": "list_containers", "nth": 1},
        ]})
    }

    #[tokio::test]
    async fn a_replacement_claims_a_hostname_only_as_its_running_copy_did() {
        let hostname = json!({
            "mode": "ingress", "hostname": "web.shop.invalid",
            "load_balancer_port": 80, "container_port": 80, "http_protocol": "http",
        });
        let mut claim = intent(AdmittedPrune::Unbound);
        let claimant = claim.target.first_mut().unwrap();
        claimant.ports = vec![serde_json::from_value(hostname.clone()).unwrap()];
        let claimant = claimant.name.clone();
        let homes = homes(8).await;
        let mut published = fleet(8, &homes);
        published
            .machines
            .iter_mut()
            .flat_map(|machine| &mut machine.containers)
            .find(|container| {
                container.namespace.as_str() == "shop" && container.service == claimant
            })
            .unwrap()
            .ports = vec![serde_json::from_value(hostname).unwrap()];
        let (plan, _) = plan_on(fleet(8, &homes), delayed_once(), &claim).await;
        assert_eq!(retired(&plan), [container_id("m1-old")]);

        let (plan, _) = plan_on(published.clone(), delayed_once(), &claim).await;
        assert_eq!(replaced(&plan), 3);
        assert!(retired(&plan).is_empty());
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );

        claim.options.signed.insert(claimant);
        let (plan, _) = plan_on(published, delayed_once(), &claim).await;
        assert_eq!(retired(&plan), [container_id("m1-old")]);
    }

    fn kept(service: &str, replicas: u32, port: Option<u16>) -> RequestedServiceSpec {
        serde_json::from_value(json!({
            "name": service,
            "mode": { "mode": "replicated", "replicas": replicas },
            "container": { "image": format!("{service}:1"), "pull_policy": "missing" },
            "ports": port.map(|port| vec![json!({
                "mode": "host", "bind": {"kind": "all"}, "published_port": port,
                "container_port": port, "transport_protocol": "tcp",
            })]).unwrap_or_default(),
        }))
        .unwrap()
    }

    fn adding(specs: &[RequestedServiceSpec]) -> DeployIntent {
        let mut intent = DeployIntent::apply_all(
            Namespace::parse("shop").unwrap(),
            specs,
            PlanOptions::default(),
        );
        intent.options.admitted_prune = AdmittedPrune::Unbound;
        intent
    }

    fn server(id: MachineId) -> String {
        format!("m{}", u64::from_str_radix(&id.to_string(), 16).unwrap() - 1)
    }

    fn started(plan: &DeployPlan) -> Vec<(String, MachineId)> {
        plan.operations()
            .iter()
            .filter_map(|operation| {
                let DeployOperation::RunContainer {
                    machine_id, spec, ..
                } = operation
                else {
                    return None;
                };
                Some((spec.name.to_string(), *machine_id))
            })
            .collect()
    }

    #[tokio::test]
    async fn a_scale_up_adds_only_the_extra_copy() {
        let homes = homes(256).await;
        let grown = adding(&[
            kept("web", 2, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ]);

        let (plan, _) = plan_on(fleet(256, &homes), json!({}), &grown).await;

        let [(ref service, _)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };
        assert_eq!(service, "web");
        assert_eq!(retired(&plan), [container_id("m1-old")]);
    }

    #[tokio::test]
    async fn a_first_deploy_places_all_six_copies() {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(
            fleet(256, &BTreeMap::new()),
            Scenario::default(),
            sockets.path(),
            None,
        )
        .unwrap();
        let first = adding(&[
            kept("web", 3, None),
            kept("api", 2, None),
            kept("worker", 1, None),
        ]);

        let plan = plan(&fleet, &first).await;

        assert_eq!(started(&plan).len(), 6);
        assert!(
            plan.preview().warnings.iter().all(|warning| !matches!(
                warning,
                DeployWarning::ObservationFailed {
                    kind: ObservationKind::Volume,
                    ..
                } | DeployWarning::ObservationOmitted {
                    kind: ObservationKind::Volume,
                    ..
                }
            )),
            "{:?}",
            plan.preview().warnings
        );
    }

    #[tokio::test]
    async fn a_new_service_whose_pick_holds_its_port_reads_the_next_one() {
        let homes = homes(256).await;
        let mut specs = vec![
            kept("web", 1, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ];
        specs.push(kept("cart", 1, Some(8080)));
        let arrives = adding(&specs);

        let (plan, _) = plan_on(fleet(256, &homes), json!({}), &arrives).await;
        let [(_, first)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };

        let mut taken = fleet(256, &homes);
        taken
            .machines
            .iter_mut()
            .find(|machine| machine.id == first)
            .unwrap()
            .containers
            .first_mut()
            .unwrap()
            .ports = vec![
            serde_json::from_value(json!({
                "mode": "host", "bind": {"kind": "all"}, "published_port": 8080,
                "container_port": 8080, "transport_protocol": "tcp",
            }))
            .unwrap(),
        ];
        let (plan, _) = plan_on(taken, json!({}), &arrives).await;
        let [(_, next)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };
        assert_ne!(next, first);
    }

    #[tokio::test]
    async fn a_missing_listing_matters_when_scaling_an_existing_service() {
        let homes = homes(8).await;
        let mut specs = vec![
            kept("web", 1, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ];
        specs.push(kept("cart", 1, None));
        let (plan, _) = plan_on(fleet(8, &homes), delayed_once(), &adding(&specs)).await;
        assert_eq!(started(&plan).len(), 1);
        assert!(
            started(&plan)
                .iter()
                .all(|(name, id)| name == "cart" && server(*id) != "m7")
        );
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );

        let mut hidden = fleet(8, &homes);
        let slow = hidden
            .machines
            .iter_mut()
            .find(|machine| machine.name.as_str() == "m7")
            .unwrap();
        slow.containers.push(
            serde_json::from_value(json!({
                "id": "m7-cart", "namespace": "shop", "service": "cart", "image": "cart:1",
                "state": "running", "rotation": "in", "unrowed": true,
            }))
            .unwrap(),
        );
        let (plan, _) = plan_on(hidden, delayed_once(), &adding(&specs)).await;
        assert!(started(&plan).is_empty(), "{:?}", plan.operations());
        assert!(retired(&plan).is_empty());

        let scaled = adding(&[
            kept("web", 2, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ]);
        let (plan, _) = plan_on(fleet(8, &homes), delayed_once(), &scaled).await;
        assert_eq!(started(&plan).len(), 1);
        assert_eq!(retired(&plan), [container_id("m1-old")]);
    }

    #[tokio::test]
    async fn a_move_waits_for_an_unrelated_listing_before_pruning() {
        let homes = homes(8).await;
        let holders = homes
            .values()
            .copied()
            .map(server)
            .chain(["m1".to_owned()])
            .collect::<BTreeSet<_>>();
        let mut unheld = (0..8_u64).filter(|index| !holders.contains(&format!("m{index}")));
        let (to, silent) = (unheld.next().unwrap(), unheld.next().unwrap());
        let to = MachineId::parse(format!("{:032x}", to + 1)).unwrap();
        let mut web = kept("web", 1, None);
        web.placement.constraints =
            [ployz_core::PlacementConstraint::parse(format!("node.id == {to}")).unwrap()].into();
        let moved = adding(&[web, kept("api", 1, None), kept("worker", 1, None)]);

        let stalled = json!({"faults": [
            {"fault": "stall", "machine": format!("m{silent}"), "command": "list_containers", "nth": 1},
        ]});
        let (plan, _) = plan_on(fleet(8, &homes), stalled, &moved).await;

        assert_eq!(started(&plan), [("web".to_owned(), to)]);
        assert_eq!(plan.preview().moves.len(), 1);
        assert_eq!(retired(&plan), [container_id("m1-old")]);
    }

    fn migrating(replicas: u32) -> DeployIntent {
        let web = json!({
            "name": "web",
            "mode": { "mode": "replicated", "replicas": replicas },
            "container": { "image": "web:2", "pull_policy": "missing" },
            "pre_deploy": { "command": ["migrate"] },
        });
        adding(&[
            serde_json::from_value(web).unwrap(),
            kept("api", 1, None),
            kept("worker", 1, None),
        ])
    }

    fn runs_a_hook(plan: &DeployPlan) -> bool {
        plan.operations()
            .iter()
            .any(|operation| matches!(operation, DeployOperation::RunHook { .. }))
    }

    #[tokio::test]
    async fn one_silent_server_costs_a_migration_at_most_one_deadline() {
        let homes = homes(8).await;
        let held = homes
            .values()
            .copied()
            .map(server)
            .chain(["m1".to_owned()])
            .collect::<BTreeSet<_>>();
        let silent = (0..8)
            .map(|index| format!("m{index}"))
            .find(|name| !held.contains(name))
            .unwrap();
        let stalled = json!({"faults": [
            {"fault": "stall", "machine": silent, "command": "list_containers"},
        ]});

        let (plan, took) = plan_on(fleet(8, &homes), stalled, &migrating(1)).await;

        assert!(runs_a_hook(&plan), "{:?}", plan.operations());
        assert!(names(&plan, &silent), "{:?}", plan.preview().warnings);
        assert!(
            took < crate::connect::TARGET_RPC_TIMEOUT * 3 / 2,
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn two_silent_servers_share_one_listing_deadline() {
        let homes = homes(8).await;
        let stalled = json!({"faults": [
            {"fault": "stall", "machine": "m1", "command": "list_containers"},
            {"fault": "stall", "machine": "m7", "command": "list_containers"},
        ]});
        let grown = adding(&[
            kept("web", 2, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ]);
        let (plan, took) = plan_on(fleet(8, &homes), stalled, &grown).await;
        assert_eq!(started(&plan).len(), 1);
        assert!(retired(&plan).is_empty());
        assert!(names(&plan, "m1") && names(&plan, "m7"));
        assert!(
            took < crate::connect::TARGET_RPC_TIMEOUT * 3 / 2,
            "{took:?}"
        );
    }

    #[tokio::test]
    async fn a_migration_retires_a_hook_even_after_one_late_answer() {
        let homes = homes(8).await;
        let mut file = fleet(8, &homes);
        let away = file
            .machines
            .iter_mut()
            .find(|machine| {
                !homes.values().any(|home| *home == machine.id)
                    && !["m0", "m1"].contains(&machine.name.as_str())
            })
            .unwrap();
        away.containers.push(
            serde_json::from_value(json!({
                "id": "web-hook", "namespace": "shop", "service": "web", "image": "web:1",
                "state": "running", "hook": true, "unrowed": true,
            }))
            .unwrap(),
        );
        let away = away.id;
        for fault in ["drop_reply", "stall"] {
            let scenario = json!({"faults": [
                {"fault": fault, "machine": server(away), "command": "list_containers", "nth": 1},
            ]});

            let (plan, _) = plan_on(file.clone(), scenario, &migrating(1)).await;

            assert!(
                plan.operations().iter().any(|operation| matches!(
                    operation,
                    DeployOperation::StopHook { machine_id, container_id: hook }
                        if *machine_id == away && *hook == container_id("web-hook")
                )),
                "{fault} left the running hook behind"
            );
        }
    }

    fn names(plan: &DeployPlan, server: &str) -> bool {
        plan.preview()
            .warnings
            .iter()
            .any(|warning| warning.to_string().contains(&format!("on Server {server}")))
    }

    fn whole(plan: &DeployPlan) -> bool {
        plan.preview()
            .warnings
            .iter()
            .all(|warning| warning.observation_gap().is_none())
    }

    #[tokio::test]
    async fn a_roster_with_no_membership_sample_keeps_the_prune_from_running() {
        let unsampled = (1..8)
            .map(|index| (format!("m{index}"), "unknown"))
            .collect::<BTreeMap<_, _>>();
        let scenario = json!({
            "faults": [{"fault": "stall", "machine": "m7", "command": "list_containers"}],
            "rows_membership": unsampled,
        });
        let (plan, took) = redeploy(8, scenario, intent(AdmittedPrune::Unbound)).await;

        assert!(took < crate::connect::TARGET_RPC_TIMEOUT, "{took:?}");
        assert_eq!(replaced(&plan), 3);
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(retired(&plan).is_empty());
        assert!(names(&plan, "m7"), "the first roster still requires it");
        assert!(names(&plan, "m0"), "the entry whose rows held no sample");
        assert!(whole(&plan));
    }

    #[tokio::test]
    async fn a_late_listing_cannot_supply_a_missing_membership_sample() {
        let homes = BTreeMap::from([
            (
                "web".into(),
                MachineId::parse(format!("{:032x}", 4)).unwrap(),
            ),
            (
                "api".into(),
                MachineId::parse(format!("{:032x}", 5)).unwrap(),
            ),
            (
                "worker".into(),
                MachineId::parse(format!("{:032x}", 6)).unwrap(),
            ),
        ]);
        let unsampled = (1..8)
            .map(|index| (format!("m{index}"), "unknown"))
            .collect::<BTreeMap<_, _>>();
        let scenario = json!({
            "faults": [{"fault": "stall", "machine": "m0", "command": "list_containers", "nth": 1}],
            "rows_membership": unsampled,
        });

        let (plan, _) = plan_on(fleet(8, &homes), scenario, &migrating(1)).await;

        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(retired(&plan).is_empty());
        assert!(names(&plan, "m0"));
    }

    #[tokio::test]
    async fn only_an_unanswered_listing_leaves_a_late_proxy_gap() {
        let homes = homes(8).await;
        for answered in [true, false] {
            let sockets = tempfile::tempdir().unwrap();
            let fleet = FakeFleet::start(
                fleet(8, &homes),
                serde_json::from_value(json!({
                    "faults": [{"fault": "stall", "machine": "m7", "command": "list_containers"}],
                }))
                .unwrap(),
                sockets.path(),
                None,
            )
            .unwrap();

            let plan = plan(&fleet, &intent(AdmittedPrune::Unbound)).await;
            assert_eq!(
                plan.preview().prune_refusal,
                Some(PruneRefusal::IncompleteSnapshot)
            );
            assert!(plan.facts().acks_unwritten.is_empty());

            if answered {
                fleet.release_stalls();
            }
            let mut gaps = plan.facts().late_gaps.clone().unwrap();
            while gaps.changed().await.is_ok() {}
            let ids: Vec<_> = gaps.borrow().iter().copied().map(server).collect();
            assert_eq!(ids, if answered { vec![] } else { vec!["m7"] });
        }
    }

    #[tokio::test]
    async fn a_server_down_at_first_that_takes_calls_now_keeps_the_prune_from_running() {
        let homes = homes(8).await;
        let mut file = fleet(8, &homes);
        let returned = file
            .machines
            .iter_mut()
            .find(|machine| {
                !["m0", "m1"].contains(&machine.name.as_str())
                    && !homes.values().any(|home| *home == machine.id)
            })
            .unwrap();
        returned.online = false;
        let returned = returned.name.to_string();
        let scenario = json!({ "rows_membership": { returned.clone(): "up" } });

        let (plan, _) = plan_on(file, scenario, &intent(AdmittedPrune::Unbound)).await;

        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(retired(&plan).is_empty());
        assert!(names(&plan, &returned));
        assert!(whole(&plan));
    }

    #[tokio::test]
    async fn a_copy_missing_from_the_cached_rows_is_still_replaced_or_retired() {
        let homes = homes(8).await;
        let mut file = fleet(8, &homes);
        let hidden = file
            .machines
            .iter_mut()
            .find(|machine| {
                machine.name.as_str() != "m1" && !homes.values().any(|home| *home == machine.id)
            })
            .unwrap();
        hidden.containers.push(
            serde_json::from_value(json!({
                "id": "hidden-web", "namespace": "shop", "service": "web",
                "image": "web:1", "state": "running", "unrowed": true,
            }))
            .unwrap(),
        );

        let (plan, _) = plan_on(file, json!({}), &intent(AdmittedPrune::Unbound)).await;
        assert!(
            plan.operations()
                .iter()
                .any(|op| op.container_id() == Some(container_id("hidden-web")))
        );
        assert_eq!(retired(&plan), [container_id("m1-old")]);
    }

    #[tokio::test]
    async fn an_inactive_copy_needs_a_full_listing_before_replacement() {
        let homes = homes(8).await;
        let mut file = fleet(8, &homes);
        file.machines
            .iter_mut()
            .flat_map(|machine| &mut machine.containers)
            .find(|container| container.name.ends_with("-web"))
            .unwrap()
            .rotation = CopyRotation::Out;

        let (plan, _) = plan_on(file, delayed_once(), &intent(AdmittedPrune::Unbound)).await;

        assert_eq!(retired(&plan), [container_id("m1-old")]);
        assert!(plan.operations().iter().any(|op| op.container_id()
            == Some(container_id(&format!(
                "{}-web",
                server(*homes.get("web").unwrap())
            )))));
    }

    #[tokio::test]
    async fn a_deploy_prunes_only_what_the_admission_named() {
        let (plan, _) = redeploy(8, json!({}), intent(AdmittedPrune::Names(BTreeSet::new()))).await;

        assert_eq!(replaced(&plan), 3);
        assert_eq!(plan.preview().prune_refusal, Some(PruneRefusal::Unadmitted));
        assert!(retired(&plan).is_empty());
    }
}
