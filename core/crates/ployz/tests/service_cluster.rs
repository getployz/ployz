use ployz::cluster::ClientExt as _;
use ployz::connect::Call;
use std::{process, time::Duration};

use crate::support::containers;

use ployz_core::{
    ContainerAction, ContainerId, ContainerKind, InspectContainerRequest, Machine, MachineId,
    MachineTarget, Namespace, ResolvedServiceSpec, ServiceId, ServiceSelector, op, select_service,
};
use ployz_testkit::{Cluster, ClusterPlan, poll_until};

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn service_observations_and_lifecycle_remain_partial_in_a_real_cluster() {
    let plan = ClusterPlan::new(&format!("l3-service-{}", process::id()), 2).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    let machines = cluster.initialize_two().await.unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = ployz::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(&direct),
        None,
    )
    .await
    .unwrap();
    assert_l3_061_default_spec(&cluster, &mut client, &machines[0]).await;
    assert_l3_062_full_spec(&cluster, &mut client, &machines[0]).await;

    let service_id = ServiceId::random();
    let first = spec(&service_id, "shared", "v1");
    let second = spec(&service_id, "shared", "v2");
    containers::run_routed(
        &client,
        machines[0].id,
        ContainerKind::ServiceContainer,
        Namespace::parse("app").unwrap(),
        first.clone(),
    )
    .await
    .unwrap();
    containers::run_routed(
        &client,
        machines[1].id,
        ContainerKind::ServiceContainer,
        Namespace::parse("app").unwrap(),
        second.clone(),
    )
    .await
    .unwrap();
    containers::run(
        &client,
        machines[0].id,
        ContainerKind::PreDeployHook,
        Namespace::parse("app").unwrap(),
        first.clone(),
    )
    .await
    .unwrap();
    containers::run(
        &client,
        machines[1].id,
        ContainerKind::PreDeployHook,
        Namespace::parse("app").unwrap(),
        second.clone(),
    )
    .await
    .unwrap();

    let live = wait_for_services(&mut client, 1, 4).await;
    let observed = select_service(&live.services(), &ServiceSelector::from(&service_id))
        .unwrap()
        .clone();
    assert_eq!(observed.containers.len(), 2);
    assert_eq!(observed.hook_containers.len(), 2);
    assert_ne!(
        observed
            .containers
            .first()
            .unwrap()
            .as_observation()
            .resolved_spec,
        observed
            .containers
            .get(1)
            .unwrap()
            .as_observation()
            .resolved_spec
    );

    let collision_id = ServiceId::random();
    containers::run(
        &client,
        machines[1].id,
        ContainerKind::ServiceContainer,
        Namespace::parse("shop-staging").unwrap(),
        spec(&collision_id, "shared", "collision"),
    )
    .await
    .unwrap();
    let live = wait_for_services(&mut client, 2, 5).await;
    let services = live.services();
    let error = select_service(&services, &ServiceSelector::parse("shared").unwrap()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Service Name \"shared\" matches multiple Services: app/shared, shop-staging/shared"
    );
    assert_eq!(
        select_service(&services, &ServiceSelector::parse("app/shared").unwrap())
            .unwrap()
            .service_id,
        service_id
    );
    assert_eq!(
        select_service(
            &services,
            &ServiceSelector::parse("shop-staging/shared").unwrap()
        )
        .unwrap()
        .service_id,
        collision_id
    );

    cluster.remote_machine_api_rule(0, "--insert").unwrap();
    let partial = client
        .live_services(ployz_core::EnvironmentValues::Redacted)
        .await
        .unwrap();
    assert_eq!(partial.containers.successes.len(), 1);
    assert_eq!(partial.containers.failures.len(), 1);

    let started = client
        .change_observed_service(
            &observed,
            ContainerAction::Start,
            None,
            None,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(started.successes.len(), 1);
    assert_eq!(started.failures.len(), 1);
    assert!(started.successes.iter().all(|success| {
        observed
            .hook_containers
            .iter()
            .all(|hook| hook.as_observation().container_id != success.value.container_id)
    }));

    let stopped = client
        .change_observed_service(
            &observed,
            ContainerAction::Stop,
            Some("SIGTERM".into()),
            Some(10),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(stopped.successes.len(), 2);
    assert_eq!(stopped.failures.len(), 2);
    assert!(
        stopped
            .failures
            .iter()
            .all(|failure| failure.machine_id == machines[1].id)
    );
    assert_ne!(
        stopped.failures.first().unwrap().error.container_id,
        stopped.failures.get(1).unwrap().error.container_id
    );
    let removed = client
        .change_observed_service(
            &observed,
            ContainerAction::Remove,
            None,
            Some(10),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(removed.successes.len(), 2);
    assert_eq!(removed.failures.len(), 2);

    cluster.remote_machine_api_rule(0, "--delete").unwrap();
    let live = client
        .live_services(ployz_core::EnvironmentValues::Redacted)
        .await
        .unwrap();
    let services = live.services();
    let service = select_service(&services, &ServiceSelector::from(&service_id)).unwrap();
    client
        .change_observed_service(
            service,
            ContainerAction::Remove,
            None,
            Some(10),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    let live = client
        .live_services(ployz_core::EnvironmentValues::Redacted)
        .await
        .unwrap();
    let services = live.services();
    let service = select_service(&services, &ServiceSelector::from(&collision_id)).unwrap();
    client
        .change_observed_service(
            service,
            ContainerAction::Remove,
            None,
            Some(10),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    poll_until(
        Duration::from_secs(15),
        "every Service is removed",
        async || {
            client
                .live_services(ployz_core::EnvironmentValues::Redacted)
                .await
                .is_ok_and(|live| live.services().is_empty())
        },
    )
    .await
    .unwrap();
}

async fn assert_l3_061_default_spec(
    cluster: &Cluster,
    client: &mut ployz::connect::Client,
    machine: &Machine,
) {
    let service_id = ServiceId::random();
    let spec: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
        "service_id": service_id,
        "name": "l3-default",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "alpine:3.23.3", "pull_policy": "missing" }
    }))
    .unwrap();
    let created = containers::run(
        client,
        machine.id,
        ContainerKind::ServiceContainer,
        Namespace::parse("app").unwrap(),
        spec.clone(),
    )
    .await
    .unwrap();

    let observed = inspect_container(client, machine.id, created).await;
    assert_eq!(observed.resolved_spec, spec);
    let docker = docker_inspect(cluster, 0, &created);
    assert_eq!(
        docker
            .pointer("/Config/Labels/ployz.service.id")
            .and_then(serde_json::Value::as_str),
        Some(service_id.as_str())
    );
    assert_eq!(
        docker
            .pointer("/HostConfig/RestartPolicy/Name")
            .and_then(serde_json::Value::as_str),
        Some("unless-stopped")
    );
    assert!(
        docker
            .pointer("/Config/Env")
            .and_then(serde_json::Value::as_array)
            .unwrap()
            .iter()
            .any(|value| value == &format!("PLOYZ_MACHINE_ID={}", machine.id))
    );
    assert_eq!(stored_spec(cluster, 0, &created), spec);

    remove_container(client, machine.id, created).await;
    assert_removed(cluster, 0, &created);
}

async fn assert_l3_062_full_spec(
    cluster: &Cluster,
    client: &mut ployz::connect::Client,
    machine: &Machine,
) {
    let spec: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
        "service_id": ServiceId::random(),
        "name": "l3-full",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sleep", "30"],
            "environment": { "TOKEN": "secret" },
            "cap_add": ["CHOWN"],
            "cap_drop": ["NET_RAW"],
            "healthcheck": { "state": "configured", "test": ["CMD", "true"], "interval_millis": 1000 },
            "pull_policy": "missing",
            "init": true,
            "user": "0",
            "working_directory": "/tmp",
            "resources": {
                "memory_bytes": 67108864,
                "memory_reservation_bytes": 33554432,
                "shared_memory_bytes": 33554432,
                "ulimits": { "nofile": { "soft": 1024, "hard": 2048 } }
            },
            "config_mounts": [{
                "config_name": "settings",
                "target": "/etc/settings.conf",
                "mode": 288
            }]
        },
        "ports": [{
            "mode": "host",
            "bind": { "kind": "address", "address": "127.0.0.1" },
            "published_port": 49111,
            "container_port": 8080,
            "transport_protocol": "tcp"
        }],
        "volumes": [{
            "reference": "scratch",
            "source": { "kind": "tmpfs", "size_bytes": 1048576, "mode": 448 }
        }],
        "mounts": [{ "volume": "scratch", "target": "/scratch" }],
        "configs": [{ "name": "settings", "content": [107, 61, 118, 10] }]
    }))
    .unwrap();
    let created = containers::run(
        client,
        machine.id,
        ContainerKind::ServiceContainer,
        Namespace::parse("app").unwrap(),
        spec.clone(),
    )
    .await
    .unwrap();

    let observed = inspect_container(client, machine.id, created).await;
    assert_eq!(observed.resolved_spec, spec);
    let docker = docker_inspect(cluster, 0, &created);
    assert_eq!(
        docker
            .pointer("/HostConfig/Memory")
            .and_then(serde_json::Value::as_i64),
        Some(67_108_864)
    );
    assert_eq!(
        docker
            .pointer("/HostConfig/MemoryReservation")
            .and_then(serde_json::Value::as_i64),
        Some(33_554_432)
    );
    assert!(
        docker
            .pointer("/HostConfig/PortBindings/8080~1tcp")
            .is_some_and(serde_json::Value::is_array)
    );
    assert!(
        docker
            .pointer("/Config/Env")
            .and_then(serde_json::Value::as_array)
            .unwrap()
            .iter()
            .any(|value| value == "TOKEN=secret")
    );
    assert_eq!(stored_spec(cluster, 0, &created), spec);

    remove_container(client, machine.id, created).await;
    assert_removed(cluster, 0, &created);
}

async fn inspect_container(
    client: &mut ployz::connect::Client,
    machine_id: MachineId,
    container_id: ContainerId,
) -> ployz_core::ContainerObservation {
    client
        .call::<op::InspectContainer>(
            InspectContainerRequest { container_id },
            Call::target_read(&MachineTarget::from(&machine_id)),
        )
        .await
        .unwrap()
        .container
}

async fn remove_container(
    client: &mut ployz::connect::Client,
    machine_id: MachineId,
    container_id: ContainerId,
) {
    containers::remove(client, machine_id, container_id)
        .await
        .unwrap();
}

fn docker_inspect(
    cluster: &Cluster,
    machine_index: usize,
    container_id: &ContainerId,
) -> serde_json::Value {
    let output = cluster
        .machine_shell(machine_index, &format!("docker inspect {container_id}"))
        .unwrap();
    serde_json::from_str::<Vec<serde_json::Value>>(&output)
        .unwrap()
        .pop()
        .unwrap()
}

fn stored_spec(
    cluster: &Cluster,
    machine_index: usize,
    container_id: &ContainerId,
) -> ResolvedServiceSpec {
    let output = cluster
        .machine_shell(
            machine_index,
            &format!(
                "sqlite3 /var/lib/ployz/machine.db \"SELECT service_spec FROM containers WHERE id = '{container_id}';\""
            ),
        )
        .unwrap();
    serde_json::from_str(output.trim()).unwrap()
}

fn assert_removed(cluster: &Cluster, machine_index: usize, container_id: &ContainerId) {
    assert!(
        cluster
            .machine_shell(machine_index, &format!("docker inspect {container_id}"))
            .is_err()
    );
    let stored = cluster
        .machine_shell(
            machine_index,
            &format!(
                "sqlite3 /var/lib/ployz/machine.db \"SELECT service_spec FROM containers WHERE id = '{container_id}';\""
            ),
        )
        .unwrap();
    assert!(stored.trim().is_empty());
}

async fn wait_for_services(
    client: &mut ployz::connect::Client,
    service_count: usize,
    container_count: usize,
) -> ployz_core::LiveServices<ployz_core::RpcError> {
    poll_until(
        Duration::from_secs(30),
        &format!("{service_count} Services with {container_count} Containers"),
        async || {
            // Included: callers compare resolved specs that differ only by environment.
            let live = client
                .live_services(ployz_core::EnvironmentValues::Included)
                .await
                .ok()?;
            let containers = live
                .containers
                .successes
                .iter()
                .map(|success| success.value.len())
                .sum::<usize>();
            (live.services().len() == service_count && containers == container_count)
                .then_some(live)
        },
    )
    .await
    .unwrap()
}

fn spec(service_id: &ServiceId, name: &str, version: &str) -> ResolvedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "service_id": service_id,
        "name": name,
        "mode": { "mode": "replicated", "replicas": 2 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sleep", "30"],
            "environment": { "VERSION": version },
            "pull_policy": "missing"
        },
        "pre_deploy": { "command": ["true"] }
    }))
    .unwrap()
}

/// A Server dies with the only copy of three Services. Only what a person agreed to starts on
/// the other Server, once, under its own ID and with its secret and config file. Data is never
/// started without its folder. The old copies go once their Server is back.
#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn a_dead_servers_services_start_elsewhere_once_and_whole() {
    use ployz_client::lost::{self, Held, Seen};
    use ployz_client::patch::{Beside, read_live};
    use ployz_core::patch::{Edit, Patch};
    use ployz_core::{DeployOutcome, EnvValue, ServiceName};

    let plan = ClusterPlan::new(&format!("l3-lost-{}", process::id()), 2).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    let machines = cluster.initialize_two().await.unwrap();
    let to = |index: usize| {
        ployz::context::Connection::tcp(cluster.api_socket_address(index).unwrap())
            .with_machine_id(machines[index].id)
    };
    let mut client = ployz::connect::connect_selected_with(
        ployz::context::SelectedConnections {
            source: ployz::context::ConnectionSource::Direct,
            connections: vec![to(0)],
        },
        std::sync::Arc::new(ployz::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
    .with_routes(ployz::cluster::Routes::chosen(vec![to(0), to(1)], false));
    for machine in &machines {
        let key = shipping_key().public().into();
        client
            .call::<op::SetDevice>(
                ployz_core::SetDeviceRequest::Approve { key },
                Call::once().to(&MachineTarget::from(&machine.id)),
            )
            .await
            .unwrap();
    }
    let sealing = (client.confirm_entry().await.unwrap())
        .and_then(ployz_core::Sealing::held_key)
        .unwrap();
    let namespace = Namespace::parse("shop--production").unwrap();
    let identity = ployz_core::SealedIdentity {
        organization: "standalone".into(),
        environment: namespace.environment_id(),
        service: uuid::Uuid::new_v4(),
    };
    let token = ployz_core::seal_value(&sealing, &identity, "TOKEN", "s3cret").unwrap();
    let image = ployz_client::pin_public("alpine:3.23.3").await.unwrap();
    let bind = "/srv/files";
    cluster.prepare_bind(1, bind, "kept").unwrap();
    let mut first = Patch::empty(namespace.clone());
    for (name, data) in [("api", false), ("web", false), ("db", true)] {
        let mut spec = serde_json::json!({
            "name": name,
            "mode": {"mode": "replicated", "replicas": 1},
            "configs": [{"name": "app.conf", "content": b"greeting = hi"}],
            "container": {
                "image": image.as_str(), "command": ["sleep", "3000"], "pull_policy": "missing",
                "environment": {"TOKEN": EnvValue::Sealed(token.value.clone())},
                "sealed_identity": identity,
                "config_mounts": [{"config_name": "app.conf", "target": "/etc/app.conf", "uid": 0, "gid": 0, "mode": 0o444}],
            },
        });
        if data {
            spec["volumes"] = serde_json::json!([{"reference": "files", "source": {"kind": "bind", "machine_path": bind}}]);
            spec["mounts"] = serde_json::json!([{"volume": "files", "target": "/files"}]);
        }
        first.put_new(serde_json::from_value(spec).unwrap());
    }
    accept_services(&client, &machines[0], false).await;
    poll_until(Duration::from_secs(60), "both answer", async || {
        read_live(&mut client)
            .await
            .is_ok_and(|live| live.complete())
    })
    .await
    .unwrap();
    let began = ship(&mut client, &first, &Beside::default()).await.unwrap();
    let DeployOutcome::Success { .. } = began.outcome else {
        panic!("{:?}", began.outcome)
    };
    accept_services(&client, &machines[0], true).await;
    poll_until(Duration::from_secs(90), "copies kept", async || {
        let target = MachineTarget::from(&machines[0].id);
        let kept = client
            .call_shared::<op::ListPeerSpecs>(
                ployz_core::ListPeerSpecsRequest {},
                Call::target_read_once(&target),
            )
            .await;
        kept.is_ok_and(|kept| kept.specs.len() == 3 && kept.whole == [machines[1].id])
    })
    .await
    .unwrap();

    cluster.stop(1).unwrap();
    let live = read_live(&mut client).await.unwrap();
    assert!(!live.complete());
    let moments_after = lost::read(&client, &live).await;
    assert!(moments_after.lost.unwrap().is_empty());
    assert_eq!(moments_after.unsure[0].seen, Seen::Silent);
    link_reads_down(&cluster, &mut client, &machines[1]).await;
    let live = read_live(&mut client).await.unwrap();
    let gone = lost::read(&client, &live).await.lost.unwrap();
    let held: Vec<_> = (gone.iter())
        .map(|lost| (lost.service.as_str(), lost.held.clone()))
        .collect();
    let volumes = vec![bind.to_owned()];
    assert_eq!(
        held,
        [
            ("api", None),
            ("db", Some(Held::Data { volumes })),
            ("web", None)
        ]
    );

    let [api, db, web] = &gone[..] else {
        panic!("{gone:?}")
    };
    let [api, db, web] = [&api.spec, &db.spec, &web.spec];
    let nothing = Patch::empty(namespace.clone());
    let declined = ship(&mut client, &nothing, &Beside::default()).await;
    assert!(declined.is_none(), "{declined:?}");

    let agreed = Beside {
        returning: vec![api.clone(), web.clone()],
        ..Default::default()
    };
    let mut changed = nothing.clone();
    changed.stage(
        api.service_id,
        ServiceName::parse("api").unwrap(),
        Edit::Var {
            key: "GREETING".into(),
            from: None,
            to: Some(EnvValue::Text("hello".into())),
        },
    );
    let deployed = ship(&mut client, &changed, &agreed).await.unwrap();
    assert!(
        matches!(deployed.outcome, DeployOutcome::Success { .. }),
        "{:?}",
        deployed.outcome
    );
    let again = ship(&mut client, &nothing, &agreed).await;
    assert!(again.is_none(), "{again:?}");

    let started = |live: &ployz_core::LiveServices<_>| {
        let mut started: Vec<_> = (live.services().iter())
            .filter(|service| service.identity.namespace == namespace)
            .flat_map(|service| service.containers.clone())
            .map(|copy| {
                let copy = copy.as_observation().clone();
                (
                    copy.resolved_spec.service_id,
                    copy.machine_id,
                    copy.container_id,
                )
            })
            .collect();
        started.sort();
        started
    };
    let values = ployz_core::EnvironmentValues::Redacted;
    let copies = started(&client.live_services(values).await.unwrap());
    let mut ids = [api.service_id, web.service_id];
    ids.sort();
    assert_eq!(copies.iter().map(|copy| copy.0).collect::<Vec<_>>(), ids);
    for (_, on, container) in &copies {
        assert_eq!(*on, machines[0].id);
        let file = cluster.read_container_file(0, container, "/etc/app.conf");
        assert_eq!(file.unwrap(), "greeting = hi");
        let token = cluster.shell(0, &format!("docker exec {container} printenv TOKEN"));
        assert_eq!(String::from_utf8_lossy(&token.unwrap().stdout), "s3cret\n");
    }

    cluster.restart(1).unwrap();
    poll_until(Duration::from_secs(120), "the Server is back", async || {
        read_live(&mut client)
            .await
            .is_ok_and(|live| live.complete() && live.replaced(&namespace).len() == 2)
    })
    .await
    .unwrap();
    let live = read_live(&mut client).await.unwrap();
    assert!(lost::read(&client, &live).await.lost.unwrap().is_empty());
    let tidy = Beside {
        tidied: live.replaced(&namespace),
        returning: vec![api.clone(), web.clone()],
        ..Default::default()
    };
    ship(&mut client, &nothing, &tidy).await.unwrap();
    let after = started(&client.live_services(values).await.unwrap());
    let mut on: Vec<_> = after.iter().map(|copy| (copy.0, copy.1)).collect();
    let mut wanted = vec![
        (api.service_id, machines[0].id),
        (web.service_id, machines[0].id),
        (db.service_id, machines[1].id),
    ];
    on.sort();
    wanted.sort();
    assert_eq!(on, wanted);

    cluster.stop(1).unwrap();
    link_reads_down(&cluster, &mut client, &machines[1]).await;
    let live = read_live(&mut client).await.unwrap();
    assert_eq!(lost::read(&client, &live).await.lost.unwrap().len(), 1);
    let kept = lost::drop_copies(&client, &live, &namespace, db.service_id).await;
    assert_eq!(kept.into_keys().collect::<Vec<_>>(), [machines[1].id]);
    assert!(lost::read(&client, &live).await.lost.unwrap().is_empty());
}

/// Wait until the first Server sees its link to `stopped` down. It has to forget the last
/// handshake, which it would otherwise go by for about 5 minutes. A Server that is up would
/// shake hands again.
async fn link_reads_down(
    cluster: &Cluster,
    client: &mut ployz::connect::Client,
    stopped: &Machine,
) {
    let forget = format!("wg set ployz-wg peer {} remove", stopped.public_key);
    cluster.shell(0, &forget).unwrap();
    poll_until(Duration::from_secs(60), "the link is down", async || {
        client.machines().await.is_ok_and(|machines| {
            machines.iter().any(|seen| {
                seen.machine.id == stopped.id
                    && matches!(
                        seen.wireguard,
                        Some(ployz_core::WireGuardObservation::Down { .. })
                    )
            })
        })
    })
    .await
    .unwrap();
}

/// Deploy `patch` and `beside` with the test's own approved key.
async fn ship(
    client: &mut ployz::connect::Client,
    patch: &ployz_core::patch::Patch,
    beside: &ployz_client::patch::Beside,
) -> Option<ployz_client::patch::Deployed> {
    Box::pin(ployz_client::patch::deploy(
        client,
        patch,
        &shipping_key(),
        &tokio_util::sync::CancellationToken::new(),
        None,
        &ployz_client::patch::FirstCopies::new(),
        beside,
    ))
    .await
    .unwrap()
}

fn shipping_key() -> ployz_core::authority::Signer {
    ployz_core::authority::Signer::from_seed(&[7; 32])
}

/// Let `on` take Services or not.
async fn accept_services(client: &ployz::connect::Client, on: &ployz_core::Machine, accept: bool) {
    let update = ployz_core::MachineUpdate {
        accepts_services: Some(accept),
        ..Default::default()
    };
    client
        .call_shared::<op::UpdateMachine>(
            ployz_core::UpdateMachineRequest { update },
            Call::once().to(&MachineTarget::from(&on.id)),
        )
        .await
        .unwrap();
}
