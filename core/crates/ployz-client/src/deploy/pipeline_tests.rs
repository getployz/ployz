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

mod scoped {
    use std::collections::{BTreeMap, BTreeSet};

    use ployz_core::{
        AdmittedPrune, CopyRotation, DeployIntent, MachineId, MachineName, Namespace, PlanOptions,
        PruneRefusal, PruneScope, RemoveContainerPurpose, RequestedServiceSpec,
    };
    use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, LedgerEntry, Scenario, container_id};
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
    ) -> (DeployPlan, Vec<LedgerEntry>, std::time::Duration) {
        let homes = homes(servers).await;
        assert_eq!(homes.len(), 3);
        plan_on(fleet(servers, &homes), scenario, &intent).await
    }

    async fn plan_on(
        file: FleetFile,
        scenario: Value,
        intent: &DeployIntent,
    ) -> (DeployPlan, Vec<LedgerEntry>, std::time::Duration) {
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
        (plan, fleet.ledger().unwrap(), started.elapsed())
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
        planned(fleet, intent).await.0
    }

    async fn planned(fleet: &FakeFleet, intent: &DeployIntent) -> (DeployPlan, super::CensusTail) {
        let mut client = entry(fleet).await;
        let machines = client.machines().await.unwrap();
        super::plan_gathered(&mut client, machines, intent)
            .await
            .unwrap()
    }

    /// A client entering at m0 and holding a route to every Server's own socket.
    async fn entry(fleet: &FakeFleet) -> crate::connect::Client {
        let socket = fleet.socket(&MachineName::parse("m0").unwrap()).unwrap();
        let routes = fleet
            .sockets()
            .unwrap()
            .into_iter()
            .map(|(id, socket)| {
                crate::context::Connection::unix(socket)
                    .unwrap()
                    .with_machine_id(id)
            })
            .collect();
        crate::connect::connect_selected_with(
            crate::context::SelectedConnections {
                source: crate::context::ConnectionSource::Direct,
                connections: vec![crate::context::Connection::unix(socket).unwrap()],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
        .await
        .unwrap()
        .with_routes(crate::cluster::Routes::chosen(routes, false))
    }

    fn m7() -> MachineId {
        MachineId::parse(format!("{:032x}", 8)).unwrap()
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

    fn asked(ledger: &[LedgerEntry], command: &str, namespaced: bool) -> BTreeSet<String> {
        ledger
            .iter()
            .filter(|entry| {
                entry.command == command
                    && (entry
                        .request
                        .get("namespace")
                        .is_some_and(|value| *value != Value::Null)
                        == namespaced)
            })
            .map(|entry| entry.machine.to_string())
            .collect()
    }

    #[tokio::test]
    async fn a_redeploy_on_256_servers_reads_only_what_it_touches_and_still_prunes() {
        let (plan, ledger, _) = redeploy(256, json!({}), intent(AdmittedPrune::Unbound)).await;

        assert_eq!(replaced(&plan), 3);
        assert_eq!(plan.preview().prune_refusal, None);
        assert_eq!(retired(&plan), [container_id("m1-old")]);
        let touched = plan
            .operations()
            .iter()
            .map(|operation| operation.machine_id())
            .collect::<BTreeSet<_>>();
        let read = asked(&ledger, "list_containers", false);
        assert_eq!(read.len(), touched.len());
        assert_eq!(asked(&ledger, "list_volumes", false), read);
        let census = asked(&ledger, "list_containers", true);
        assert!(census.is_disjoint(&read));
        assert_eq!(census.len() + read.len(), 256);
    }

    #[tokio::test]
    async fn a_silent_server_skips_the_prune_without_holding_the_plan() {
        let stalled = json!({"faults": [
            {"fault": "stall", "machine": "m7", "command": "list_containers"},
        ]});
        let (plan, ledger, took) =
            redeploy(8, stalled.clone(), intent(AdmittedPrune::Unbound)).await;

        assert!(took < crate::connect::TARGET_RPC_TIMEOUT);
        assert_eq!(replaced(&plan), 3);
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(retired(&plan).is_empty());
        assert!(asked(&ledger, "list_containers", true).contains("m7"));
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
        let (plan, _, took) = redeploy(8, stalled, keep).await;
        assert!(took < crate::connect::TARGET_RPC_TIMEOUT);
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
        let listed = |ledger: &[LedgerEntry]| asked(ledger, "list_containers", false).len();

        let (_, ledger, _) = plan_on(fleet(8, &homes), json!({}), &claim).await;
        assert_eq!(listed(&ledger), 8, "a copy that didn't publish it");

        let (plan, ledger, _) = plan_on(published.clone(), json!({}), &claim).await;
        assert_eq!(replaced(&plan), 3);
        assert!(
            listed(&ledger) < 8,
            "a Free copy publishing it, claimed Free"
        );

        claim.options.signed.insert(claimant);
        let (_, ledger, _) = plan_on(published, json!({}), &claim).await;
        assert_eq!(
            listed(&ledger),
            8,
            "a Free copy publishing it, claimed signed"
        );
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
    async fn a_scale_up_on_256_servers_reads_only_the_server_it_picks() {
        let homes = homes(256).await;
        let grown = adding(&[
            kept("web", 2, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ]);

        let (plan, ledger, _) = plan_on(fleet(256, &homes), json!({}), &grown).await;

        let [(ref service, pick)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };
        assert_eq!(service, "web");
        assert_eq!(retired(&plan), [container_id("m1-old")]);
        let read = homes
            .values()
            .copied()
            .chain([pick])
            .map(server)
            .chain(["m1".to_owned()])
            .collect::<BTreeSet<_>>();
        assert_eq!(asked(&ledger, "list_volumes", false), read);
        assert_eq!(asked(&ledger, "list_containers", false), read);
        let census = asked(&ledger, "list_containers", true);
        assert_eq!(census.union(&read).count(), 256);
        assert!(!census.contains("m1"));
    }

    #[tokio::test]
    async fn a_first_deploy_on_256_servers_reads_only_the_servers_it_picks() {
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

        let picks = started(&plan)
            .into_iter()
            .map(|(_, pick)| server(pick))
            .collect::<BTreeSet<_>>();
        assert_eq!(started(&plan).len(), 6);
        let ledger = fleet.ledger().unwrap();
        assert_eq!(asked(&ledger, "list_containers", false), picks);
        assert_eq!(asked(&ledger, "list_volumes", false), picks);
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
        assert_eq!(asked(&ledger, "list_containers", true).len(), 256);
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
        let listed = |ledger: &[LedgerEntry]| asked(ledger, "list_containers", false);

        let (plan, ledger, _) = plan_on(fleet(256, &homes), json!({}), &arrives).await;
        let [(_, first)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };
        assert_eq!(listed(&ledger).len(), 5);
        assert!(listed(&ledger).contains(&server(first)));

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
        let (plan, ledger, _) = plan_on(taken, json!({}), &arrives).await;
        let [(_, next)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };
        assert_ne!(next, first);
        assert_eq!(listed(&ledger).len(), 6);
        assert!(listed(&ledger).is_superset(&[first, next].map(server).into()));
    }

    #[tokio::test]
    async fn a_scale_up_while_a_server_is_silent_to_the_census_reads_every_server_but_a_new_service_does_not()
     {
        let homes = homes(8).await;
        let grown = adding(&[
            kept("web", 2, None),
            kept("api", 1, None),
            kept("worker", 1, None),
        ]);
        let (plan, _, _) = plan_on(fleet(8, &homes), json!({}), &grown).await;
        let [(_, pick)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };
        let read = homes
            .values()
            .copied()
            .chain([pick])
            .map(server)
            .chain(["m1".to_owned()])
            .collect::<BTreeSet<_>>();
        let silent = (0..8)
            .map(|index| format!("m{index}"))
            .find(|name| !read.contains(name))
            .unwrap();

        let widen = scoped_while_silent(&homes, &silent, &grown)
            .await
            .unwrap_err();
        assert!(
            matches!(&widen, super::planning::Widen::Unheard { machine, .. } if server(*machine) == silent),
            "{widen}"
        );

        let arrives = adding(&[
            kept("web", 1, None),
            kept("api", 1, None),
            kept("worker", 1, None),
            kept("cart", 1, None),
        ]);
        let (plan, _) = scoped_while_silent(&homes, &silent, &arrives)
            .await
            .unwrap();
        assert_eq!(started(&plan).len(), 1);
    }

    #[tokio::test]
    async fn a_move_while_a_server_is_silent_to_the_census_reads_every_server() {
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

        let (plan, ledger, _) = plan_on(fleet(8, &homes), json!({}), &moved).await;
        assert_eq!(started(&plan), [("web".to_owned(), to)]);
        assert_eq!(plan.preview().moves.len(), 1);
        assert_eq!(asked(&ledger, "list_containers", false).len(), 5);

        let widen = scoped_while_silent(&homes, &format!("m{silent}"), &moved)
            .await
            .unwrap_err();
        assert!(
            matches!(&widen, super::planning::Widen::Unheard { machine, .. } if server(*machine) == format!("m{silent}")),
            "{widen}"
        );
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
    async fn a_redeploy_that_runs_a_hook_reads_only_what_it_touches() {
        let homes = homes(256).await;
        let (scoped, ledger) = scoped_heard(fleet(256, &homes), &migrating(1)).await;
        let (plan, _) = scoped.unwrap();

        assert!(runs_a_hook(&plan), "{:?}", plan.operations());
        let holders = homes
            .values()
            .copied()
            .map(server)
            .chain(["m1".to_owned()])
            .collect::<BTreeSet<_>>();
        assert_eq!(asked(&ledger, "list_containers", false), holders);
        assert_eq!(asked(&ledger, "list_containers", true).len(), 256);
    }

    #[tokio::test]
    async fn a_hook_while_a_server_is_silent_to_the_census_reads_every_server() {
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

        let widen = scoped_while_silent(&homes, &silent, &migrating(1))
            .await
            .unwrap_err();
        assert!(
            matches!(&widen, super::planning::Widen::Unheard { does: "runs a hook", machine, .. } if server(*machine) == silent),
            "{widen}"
        );
    }

    #[tokio::test]
    async fn a_hook_whose_pick_failed_both_reads_reads_every_server() {
        let homes = homes(8).await;
        let grown = migrating(2);
        let (plan, _, _) = plan_on(fleet(8, &homes), json!({}), &grown).await;
        assert!(runs_a_hook(&plan), "{:?}", plan.operations());
        let [(_, pick)] = started(&plan)[..] else {
            panic!("{:?}", plan.operations());
        };

        let widen = scoped_while_silent(&homes, &server(pick), &grown)
            .await
            .unwrap_err();
        assert!(
            matches!(&widen, super::planning::Widen::Unheard { does: "runs a hook", machine, .. } if *machine == pick),
            "{widen}"
        );
    }

    #[tokio::test]
    async fn a_hook_while_a_server_is_silent_reads_every_server_within_one_deadline() {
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

        let (plan, ledger, took) = plan_on(fleet(8, &homes), stalled, &migrating(1)).await;

        assert!(runs_a_hook(&plan), "{:?}", plan.operations());
        assert!(names(&plan, &silent), "{:?}", plan.preview().warnings);
        assert!(
            took < crate::connect::TARGET_RPC_TIMEOUT * 3 / 2,
            "{took:?}"
        );
        assert!(asked(&ledger, "list_containers", false).contains(&silent));
    }

    #[tokio::test]
    async fn a_hook_widen_stops_a_hook_only_the_full_read_finds() {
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
        let stalled = json!({"faults": [
            {"fault": "stall", "machine": server(away), "command": "list_containers", "nth": 1},
        ]});

        let (plan, _, _) = plan_on(file, stalled, &migrating(1)).await;

        assert!(
            plan.operations().iter().any(|operation| matches!(
                operation,
                DeployOperation::StopHook { machine_id, container_id: hook }
                    if *machine_id == away && *hook == container_id("web-hook")
            )),
            "{:?}",
            plan.operations()
        );
    }

    #[tokio::test]
    async fn a_hook_running_where_the_rows_miss_it_reads_every_server() {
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

        let widen = scoped_heard(file, &migrating(1)).await.0.unwrap_err();
        assert!(
            matches!(&widen, super::planning::Widen::Unrowed(machine) if *machine == away),
            "{widen}"
        );
    }

    async fn scoped_while_silent(
        homes: &BTreeMap<String, MachineId>,
        silent: &str,
        intent: &DeployIntent,
    ) -> Result<(DeployPlan, super::CensusTail), super::planning::Widen> {
        let stalled = json!({"faults": [
            {"fault": "stall", "machine": silent, "command": "list_containers"},
        ]});
        scoped_on(fleet(8, homes), stalled, intent).await
    }

    async fn scoped_on(
        file: FleetFile,
        scenario: Value,
        intent: &DeployIntent,
    ) -> Result<(DeployPlan, super::CensusTail), super::planning::Widen> {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(
            file,
            serde_json::from_value(scenario).unwrap(),
            sockets.path(),
            None,
        )
        .unwrap();
        let mut client = entry(&fleet).await;
        let machines = client.machines().await.unwrap();
        let census = super::CensusLane::start(&client, &machines, &intent.namespace);
        let rows = super::read_rows(&client).await;
        super::plan_scoped(&mut client, &machines, intent, Some(census), None, &rows).await
    }

    async fn scoped_heard(
        file: FleetFile,
        intent: &DeployIntent,
    ) -> (
        Result<(DeployPlan, super::CensusTail), super::planning::Widen>,
        Vec<LedgerEntry>,
    ) {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(file, Scenario::default(), sockets.path(), None).unwrap();
        let mut client = entry(&fleet).await;
        let machines = client.machines().await.unwrap();
        let census = super::CensusLane::start(&client, &machines, &intent.namespace);
        for (end, _) in census.calls.values() {
            end.clone().wait_for(Option::is_some).await.unwrap();
        }
        let rows = super::read_rows(&client).await;
        let scoped =
            super::plan_scoped(&mut client, &machines, intent, Some(census), None, &rows).await;
        (scoped, fleet.ledger().unwrap())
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
        let (plan, _, took) = redeploy(8, scenario, intent(AdmittedPrune::Unbound)).await;

        assert!(took < crate::connect::TARGET_RPC_TIMEOUT);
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

        let (plan, _, _) = plan_on(file, scenario, &intent(AdmittedPrune::Unbound)).await;

        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(retired(&plan).is_empty());
        assert!(names(&plan, &returned));
        assert!(whole(&plan));
    }

    #[tokio::test]
    async fn a_copy_the_rows_miss_makes_the_plan_read_every_server() {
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
        let hidden = hidden.name.to_string();

        let (_, ledger, _) = plan_on(file, json!({}), &intent(AdmittedPrune::Unbound)).await;

        let read = asked(&ledger, "list_containers", false);
        assert!(read.contains(&hidden), "{read:?}");
        assert_eq!(read.len(), 8);
    }

    #[tokio::test]
    async fn a_copy_out_of_rotation_makes_the_plan_read_every_server() {
        let homes = homes(8).await;
        let mut file = fleet(8, &homes);
        file.machines
            .iter_mut()
            .flat_map(|machine| &mut machine.containers)
            .find(|container| container.name.ends_with("-web"))
            .unwrap()
            .rotation = CopyRotation::Out;

        let (_, ledger, _) = plan_on(file, json!({}), &intent(AdmittedPrune::Unbound)).await;

        assert_eq!(asked(&ledger, "list_containers", false).len(), 8);
    }

    #[tokio::test]
    async fn a_census_prunes_only_what_the_admission_named() {
        let (plan, _, _) =
            redeploy(8, json!({}), intent(AdmittedPrune::Names(BTreeSet::new()))).await;

        assert_eq!(replaced(&plan), 3);
        assert_eq!(plan.preview().prune_refusal, Some(PruneRefusal::Unadmitted));
        assert!(retired(&plan).is_empty());
    }

    #[tokio::test]
    async fn a_census_call_that_times_out_after_the_plan_leaves_a_gap() {
        let homes = homes(8).await;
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
        let (plan, census) = planned(&fleet, &intent(AdmittedPrune::Unbound)).await;
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );
        assert!(plan.facts().acks_unwritten.is_empty());

        assert_eq!(census.late_gaps().await, BTreeSet::from([m7()]));
    }

    #[tokio::test]
    async fn a_census_call_answered_after_the_plan_leaves_no_gap() {
        let homes = homes(8).await;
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
        let (plan, census) = planned(&fleet, &intent(AdmittedPrune::Unbound)).await;
        assert_eq!(
            plan.preview().prune_refusal,
            Some(PruneRefusal::IncompleteSnapshot)
        );

        fleet.release_stalls();

        assert!(census.late_gaps().await.is_empty());
    }
}

mod picks {
    use std::collections::{BTreeMap, BTreeSet};
    use std::num::{NonZeroU16, NonZeroU32};

    use ployz_core::{
        BridgeEndpointCapacity, ContainerId, ContainerObservation, DeployIntent, HostBind,
        MachineId, MachineObservation, MembershipObservation, Namespace, PlacementConstraint,
        PlanOptions, PortPublication, Region, RequestedServiceSpec, ResolvedUpdateConfig,
        ServiceMode, ServiceName, TransportProtocol,
    };

    use crate::deploy::{DeployPlan, DeploySnapshot, plan_deploy};
    use crate::global_fixtures::{machine, requested, running_on, service_id};

    struct Draw(u64);

    impl Draw {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }

        fn one_in(&mut self, n: u64) -> bool {
            self.below(n) == 0
        }
    }

    fn service(name: &str, replicas: u32, port: bool) -> RequestedServiceSpec {
        let mut spec = requested(ServiceMode::Replicated {
            replicas: NonZeroU32::new(replicas).unwrap(),
        });
        spec.name = ServiceName::parse(name).unwrap();
        spec.container.image = format!("{name}:1");
        if port {
            spec.ports = vec![PortPublication::Host {
                bind: HostBind::All,
                published_port: NonZeroU16::new(8080).unwrap(),
                container_port: NonZeroU16::new(8080).unwrap(),
                transport_protocol: TransportProtocol::Tcp,
            }];
        }
        spec
    }

    fn by_region(mut spec: RequestedServiceSpec, counts: &[(&str, u32)]) -> RequestedServiceSpec {
        spec.regions = counts
            .iter()
            .map(|(region, count)| {
                (
                    Region::parse(*region).unwrap(),
                    NonZeroU32::new(*count).unwrap(),
                )
            })
            .collect();
        spec.mode = ServiceMode::Replicated {
            replicas: NonZeroU32::new(counts.iter().map(|(_, count)| count).sum()).unwrap(),
        };
        spec
    }

    fn copy(
        id: u64,
        on: &MachineObservation,
        namespace: &str,
        spec: &RequestedServiceSpec,
    ) -> ContainerObservation {
        let mut copy = running_on(&on.machine, 'a');
        copy.try_update(|parts| {
            parts.container_id = ContainerId::parse(format!("{id:064x}")).unwrap();
            parts.namespace = Namespace::parse(namespace).unwrap();
            parts.resolved_spec = spec
                .to_resolved(service_id('b'), ResolvedUpdateConfig::default())
                .unwrap();
        })
        .unwrap();
        copy
    }

    fn world(seed: u64) -> (DeploySnapshot, DeployIntent) {
        let mut draw = Draw(seed);
        let machines = (1..=3 + draw.below(6))
            .map(|n| {
                let hex = char::from_digit(u32::try_from(n).unwrap(), 16).unwrap();
                let mut server = machine(hex, &format!("server-{hex}"));
                if let Some(region) = ["fsn", "syd"].get(usize::try_from(draw.below(3)).unwrap()) {
                    server
                        .labels
                        .insert("region".parse().unwrap(), region.parse().unwrap());
                }
                if draw.one_in(3) {
                    server
                        .labels
                        .insert("tier".parse().unwrap(), "edge".parse().unwrap());
                }
                server.accepts_services = !draw.one_in(5);
                server.runtime.memory_total_bytes = Some((1 + draw.below(8)) << 30);
                MachineObservation::new(server, MembershipObservation::Up)
            })
            .collect::<Vec<_>>();
        let held = 1 + draw.below(2);
        let mut web = service("web", u32::try_from(held).unwrap(), draw.one_in(2));
        let mut containers = Vec::new();
        for (index, server) in machines.iter().enumerate() {
            if (index as u64) < held {
                containers.push(copy(index as u64 + 1, server, "app", &web));
            }
            if draw.one_in(3) {
                containers.push(copy(
                    100 + index as u64,
                    server,
                    "other",
                    &service("other", 1, true),
                ));
            }
        }
        let capacity = machines
            .iter()
            .map(|server| {
                let free = [0, 1, 2, 8, 8]
                    .get(usize::try_from(draw.below(5)).unwrap())
                    .copied()
                    .unwrap();
                (server.machine.id, BridgeEndpointCapacity::new(free, 0))
            })
            .collect();
        web = match draw.below(3) {
            0 => by_region(web, &[("fsn", 1 + u32::from(draw.one_in(2))), ("syd", 1)]),
            _ => {
                web.mode = ServiceMode::Replicated {
                    replicas: NonZeroU32::new(u32::try_from(held + 1 + draw.below(2)).unwrap())
                        .unwrap(),
                };
                web
            }
        };
        let mut cart = service(
            "cart",
            u32::try_from(1 + draw.below(2)).unwrap(),
            draw.one_in(2),
        );
        match draw.below(3) {
            0 => {
                cart.placement.constraints =
                    [PlacementConstraint::parse("node.labels.tier == edge").unwrap()].into();
            }
            1 => cart = by_region(cart, &[("syd", 1)]),
            _ => {}
        }
        let snapshot = DeploySnapshot {
            machines,
            containers,
            capacity: Some(capacity),
            ..DeploySnapshot::default()
        };
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            &[web, cart],
            PlanOptions::default(),
        );
        (snapshot, intent)
    }

    fn scoped(full: &DeploySnapshot) -> DeploySnapshot {
        let asked = full
            .containers
            .iter()
            .filter(|copy| copy.namespace.as_str() == "app")
            .map(|copy| copy.machine_id)
            .collect::<BTreeSet<_>>();
        let mut snapshot = read(full, &asked);
        snapshot.machines.clone_from(&full.machines);
        snapshot.unasked = full
            .machines
            .iter()
            .map(|server| server.machine.id)
            .filter(|id| !asked.contains(id))
            .collect();
        snapshot
    }

    fn read(full: &DeploySnapshot, servers: &BTreeSet<MachineId>) -> DeploySnapshot {
        DeploySnapshot {
            machines: full
                .machines
                .iter()
                .filter(|server| servers.contains(&server.machine.id))
                .cloned()
                .collect(),
            containers: full
                .containers
                .iter()
                .filter(|copy| servers.contains(&copy.machine_id))
                .cloned()
                .collect(),
            capacity: full.capacity.as_ref().map(|capacity| {
                capacity
                    .iter()
                    .filter(|(id, _)| servers.contains(id))
                    .map(|(id, free)| (*id, free.clone()))
                    .collect()
            }),
            ..DeploySnapshot::default()
        }
    }

    fn placed(plan: &DeployPlan) -> Vec<(String, MachineId, Option<ServiceName>)> {
        plan.operations()
            .iter()
            .map(|operation| {
                let kind = format!("{operation:?}");
                (
                    kind.split(|c: char| !c.is_alphanumeric())
                        .next()
                        .unwrap()
                        .to_owned(),
                    operation.machine_id(),
                    operation.service_name().cloned(),
                )
            })
            .collect()
    }

    /// A copy of `web` on Server 1 under Service ID `id`, created at `at`, named `name`.
    fn named(n: u64, id: char, at: i64, name: &str) -> ContainerObservation {
        let home = MachineObservation::new(machine('1', "server-1"), MembershipObservation::Up);
        let mut copy = copy(n, &home, "app", &service("web", 1, false));
        copy.try_update(|parts| {
            parts.created_at_unix_nanos = at;
            parts.resolved_spec.service_id = service_id(id);
            parts.resolved_spec.name = ServiceName::parse(name).unwrap();
        })
        .unwrap();
        copy
    }

    fn deploy_web(
        containers: Vec<ContainerObservation>,
    ) -> Result<DeployPlan, crate::deploy::PlanError> {
        deploy(&["web"], containers)
    }

    /// Apply exactly `names`, each changed so its copies must update.
    fn deploy(
        names: &[&str],
        containers: Vec<ContainerObservation>,
    ) -> Result<DeployPlan, crate::deploy::PlanError> {
        let snapshot = DeploySnapshot {
            machines: vec![MachineObservation::new(
                machine('1', "server-1"),
                MembershipObservation::Up,
            )],
            containers,
            ..DeploySnapshot::default()
        };
        let specs = names
            .iter()
            .map(|name| {
                let mut spec = service(name, 1, false);
                spec.container.image = format!("{name}:2");
                spec
            })
            .collect::<Vec<_>>();
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            &specs,
            PlanOptions::default(),
        );
        plan_deploy(&intent, &snapshot)
    }

    /// `copy` taken Out and stopped: it serves no name.
    fn left(mut copy: ContainerObservation) -> ContainerObservation {
        copy.try_update(|parts| {
            parts.rotation = Some(ployz_core::CopyRotation::Out);
            parts.runtime = ployz_core::ContainerRuntimeObservation::Exited { code: 0 };
        })
        .unwrap();
        copy
    }

    fn retired(plan: &DeployPlan) -> Vec<ContainerId> {
        plan.operations()
            .iter()
            .filter(|operation| {
                matches!(
                    operation,
                    ployz_core::DeployOperation::RemoveContainer {
                        purpose: ployz_core::RemoveContainerPurpose::Retire,
                        ..
                    }
                )
            })
            .filter_map(ployz_core::DeployOperation::container_id)
            .collect()
    }

    fn ingress(host: &str) -> ployz_core::PortPublication {
        ployz_core::PortPublication::Ingress {
            hostname: ployz_core::IngressHost::parse(host).unwrap(),
            load_balancer_port: NonZeroU16::new(443).unwrap(),
            container_port: NonZeroU16::new(80).unwrap(),
            http_protocol: ployz_core::HttpProtocol::Http,
            login: None,
        }
    }

    #[test]
    fn a_rename_keeps_the_hostname_its_old_name_published() {
        let published = |mut copy: ContainerObservation| {
            copy.try_update(|parts| parts.resolved_spec.ports = vec![ingress("shop.example.com")])
                .unwrap();
            copy
        };
        let snapshot = DeploySnapshot {
            machines: vec![MachineObservation::new(
                machine('1', "server-1"),
                MembershipObservation::Up,
            )],
            containers: vec![
                published(named(1, 'b', 0, "web")),
                published(named(2, 'b', 1, "web2")),
            ],
            ..DeploySnapshot::default()
        };
        let mut web2 = service("web2", 1, false);
        web2.container.image = "web2:2".into();
        web2.ports = vec![ingress("shop.example.com")];
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            &[web2],
            PlanOptions::default(),
        );

        let plan = plan_deploy(&intent, &snapshot);

        assert!(plan.is_ok(), "{:?}", plan.err());
    }

    #[test]
    fn a_leftover_under_another_name_never_speaks_for_a_serving_service() {
        // A Service serving shop, with a stopped copy it left under web.
        let serving = vec![named(1, 'b', 1, "shop"), left(named(2, 'b', 0, "web"))];

        let both = deploy(&["shop", "web"], serving.clone());
        assert!(both.is_ok(), "{:?}", both.err());

        let web = deploy(&["web"], serving).unwrap();
        let ids = web
            .operations()
            .iter()
            .filter_map(|operation| operation.spec().map(|spec| spec.service_id))
            .collect::<Vec<_>>();
        assert!(
            !ids.contains(&service_id('b')),
            "web took over the Service serving shop: {:?}",
            web.operations()
        );
    }

    #[test]
    fn applying_the_older_name_of_a_service_mid_rename_retires_none_of_it() {
        let plan = deploy(
            &["web"],
            vec![named(1, 'b', 0, "web"), named(2, 'b', 1, "api")],
        )
        .unwrap();
        assert!(retired(&plan).is_empty(), "{:?}", plan.operations());
        assert!(
            plan.preview().would_remove.is_empty(),
            "{:?}",
            plan.preview().would_remove
        );
    }

    #[test]
    fn two_names_of_one_service_are_refused_together() {
        let refused = deploy(
            &["api", "web"],
            vec![named(1, 'b', 0, "web"), named(2, 'b', 1, "api")],
        )
        .unwrap_err();
        assert!(
            matches!(
                &refused,
                crate::deploy::PlanError::OneServiceTwoNames { service_id: id, .. }
                    if *id == service_id('b')
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn a_copy_that_serves_nothing_holds_no_name() {
        // A stopped leftover of another Service named web neither refuses the deploy nor
        // takes it over.
        let plan =
            deploy_web(vec![named(1, 'b', 1, "web"), left(named(2, 'c', 0, "web"))]).unwrap();
        assert!(
            !retired(&plan).contains(&named(1, 'b', 1, "web").container_id),
            "the live Service was retired: {:?}",
            plan.operations()
        );
        let ids = plan
            .operations()
            .iter()
            .filter_map(|operation| operation.spec().map(|spec| spec.service_id))
            .collect::<Vec<_>>();
        assert!(
            !ids.is_empty() && ids.iter().all(|id| *id == service_id('b')),
            "{:?}",
            plan.operations()
        );
    }

    #[test]
    fn a_deploy_of_a_name_two_services_hold_is_refused_naming_both() {
        // Two Services named web, and one mid-rename whose older copy still holds web.
        for containers in [
            vec![named(1, 'b', 0, "web"), named(2, 'c', 1, "web")],
            vec![
                named(1, 'b', 0, "web"),
                named(2, 'b', 1, "api"),
                named(3, 'c', 0, "web"),
            ],
        ] {
            let refused = deploy_web(containers).unwrap_err();
            assert!(
                matches!(
                    &refused,
                    crate::deploy::PlanError::NameHeldTwice { first, second, .. }
                        if [*first, *second] == [service_id('b'), service_id('c')]
                ),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn a_name_an_older_copy_holds_deploys_that_service() {
        let plan = deploy_web(vec![named(1, 'b', 0, "web"), named(2, 'b', 1, "api")]).unwrap();
        let ids = plan
            .operations()
            .iter()
            .filter_map(|operation| operation.spec().map(|spec| spec.service_id))
            .collect::<Vec<_>>();
        assert!(
            !ids.is_empty() && ids.iter().all(|id| *id == service_id('b')),
            "{:?}",
            plan.operations()
        );
    }

    #[test]
    fn a_move_that_also_drops_a_copy_reads_every_server() {
        let mut edge = machine('2', "server-2");
        edge.labels
            .insert("tier".parse().unwrap(), "edge".parse().unwrap());
        let home = MachineObservation::new(machine('1', "server-1"), MembershipObservation::Up);
        let two = service("web", 2, false);
        let containers = vec![copy(1, &home, "app", &two), copy(2, &home, "app", &two)];
        let machines = vec![
            home,
            MachineObservation::new(edge, MembershipObservation::Up),
        ];
        let capacity = machines
            .iter()
            .map(|server| (server.machine.id, BridgeEndpointCapacity::new(8, 0)))
            .collect();
        let snapshot = DeploySnapshot {
            machines,
            containers,
            capacity: Some(capacity),
            ..DeploySnapshot::default()
        };
        let mut web = service("web", 1, false);
        web.placement.constraints =
            [PlacementConstraint::parse("node.labels.tier == edge").unwrap()].into();
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            &[web],
            PlanOptions::default(),
        );

        let plan = plan_deploy(&intent, &snapshot).unwrap();

        assert_eq!(plan.preview().moves.len(), 1, "{:?}", plan.operations());
        let widen = super::planning::witnessed(&plan, &snapshot, &intent).unwrap_err();
        assert!(
            matches!(
                widen,
                super::planning::Widen::Unwitnessed {
                    operation: "it takes a copy out",
                    ..
                }
            ),
            "{widen}"
        );
    }

    #[tokio::test]
    async fn picks_read_live_place_copies_where_reading_every_server_would() {
        let (mut picked, mut alternates, mut moved) = (0, 0, 0);
        let mut differ = BTreeMap::new();
        for seed in 0..600 {
            let (full, intent) = world(seed);
            let whole = plan_deploy(&intent, &full);
            let mut snapshot = scoped(&full);
            let mut rounds = 0;
            let reading = |servers: Vec<MachineObservation>| {
                rounds += 1;
                let ids = servers.iter().map(|server| server.machine.id).collect();
                std::future::ready(Ok(read(&full, &ids)))
            };
            let picks = super::read_picks(&mut snapshot, &intent, reading).await;
            let (Ok(()), Ok(plan)) = (picks, plan_deploy(&intent, &snapshot)) else {
                continue;
            };
            picked += usize::from(rounds > 0);
            alternates += usize::from(rounds > 1);
            if let Err(widen) = super::planning::witnessed(&plan, &snapshot, &intent) {
                panic!("seed {seed}: {widen}");
            }
            moved += usize::from(!plan.preview().moves.is_empty());
            let same = whole.as_ref().is_ok_and(|whole| {
                placed(whole) == placed(&plan)
                    && whole.preview().waiting == plan.preview().waiting
                    && whole.preview().blocked.len() == plan.preview().blocked.len()
            });
            if !same {
                differ.insert(
                    seed,
                    (
                        whole
                            .map(|whole| placed(&whole))
                            .map_err(|error| error.to_string()),
                        placed(&plan),
                    ),
                );
            }
        }
        assert!(differ.is_empty(), "{differ:#?}");
        assert!(picked > 150, "{picked} read picks");
        assert!(alternates > 30, "{alternates} read alternates");
        assert!(moved > 30, "{moved} moved a copy");
    }
}
