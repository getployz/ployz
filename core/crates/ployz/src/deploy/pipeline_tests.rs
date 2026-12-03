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

    use crate::deploy::{DeployOperation, DeployPlan, DeployWarning};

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
        assert_eq!(asked(&ledger, "list_containers", true).len(), 256);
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
