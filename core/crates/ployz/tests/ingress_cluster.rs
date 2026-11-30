use ployz::connect::Call;
use std::{
    process::{self, Command},
    time::Duration,
};

#[path = "support/big_stack.rs"]
mod big_stack;
#[path = "support/containers.rs"]
mod containers;

use ployz::deploy::plan_deploy;
use ployz_core::{
    CORROSION_API_PORT, ContainerAction, ContainerId, ContainerKind, HOSTNAME_VERIFY_PATH,
    INGRESS_VERIFY_PATH, ListMachinesRequest, Machine, MachineId, MembershipObservation, Namespace,
    RequestedServiceSpec, ResolvedServiceSpec, ServiceId, StopOptions, op,
};
use ployz_testkit::{Cluster, ClusterPlan, poll_until};
use tokio_util::sync::CancellationToken;

#[test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
fn caddy_projects_and_loads_cluster_services_on_three_machines() {
    big_stack::run(caddy_projects_and_loads_on_three_machines);
}

async fn caddy_projects_and_loads_on_three_machines() {
    let plan = ClusterPlan::new(&format!("l3-caddy-{}", process::id()), 3).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    let machines = cluster.initialize_three().await.unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = ployz::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(&direct),
        None,
    )
    .await
    .unwrap();

    for index in 0..machines.len() {
        wait_config(&cluster, index, |config| {
            config.contains(INGRESS_VERIFY_PATH)
        })
        .await;
    }

    cli(&direct, &ingress_role(&machines[0]));
    let caddy_id = wait_service(&mut client, "ingress", 3).await;
    let holder_id = wait_service(&mut client, "ingress-holder", 3).await;
    let caddys = wait_running(&mut client, &caddy_id, 3).await;
    let holders = wait_running(&mut client, &holder_id, 3).await;
    for (index, machine) in machines.iter().enumerate() {
        let on = |containers: &[ployz_core::ContainerObservation]| {
            let [container] = containers
                .iter()
                .filter(|container| container.machine_id == machine.id)
                .collect::<Vec<_>>()[..]
            else {
                panic!(
                    "one of each Ingress door on {}: {containers:?}",
                    machine.name
                );
            };
            container.container_id
        };
        let (caddy, holder) = (on(&caddys), on(&holders));
        let mode = cluster
            .machine_shell(
                index,
                &format!("docker inspect -f '{{{{.HostConfig.NetworkMode}}}}' {caddy}"),
            )
            .unwrap();
        assert_eq!(
            mode.trim(),
            format!("container:{holder}"),
            "Caddy on {} runs in its holder's network",
            machine.name
        );
    }

    let api_id = ServiceId::random();
    let api: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
        "service_id": api_id,
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 3 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sh", "-c", "nc -lk -p 8080 -e sh -c 'while read -r l && [ ${#l} -gt 1 ]; do :; done; printf \"HTTP/1.1 200 OK\\r\\nPloyz-Server: spoofed\\r\\nPloyz-Request-Id: spoofed\\r\\nContent-Length: 3\\r\\n\\r\\nok\\n\"'"],
            "pull_policy": "missing"
        },
        "ports": [{
            "mode": "ingress",
            "hostname": "example.test",
            "load_balancer_port": 80,
            "container_port": 8080,
            "http_protocol": "http"
        }]
    }))
    .unwrap();
    let mut api_containers = Vec::new();
    for machine in &machines {
        api_containers.push(create_and_start(&mut client, machine, api.clone()).await);
    }
    let observations = wait_running(&mut client, &api_id, 3).await;
    for (index, machine) in machines.iter().enumerate() {
        wait_config(&cluster, index, |config| {
            config.contains("http://example.test")
                && observations.iter().all(|container| {
                    config.contains(&format!("{}:8080", container.address.unwrap().0))
                })
        })
        .await;
        let (headers, body) = response(
            &cluster,
            index,
            "curl -fsS -D - -H 'Host: example.test' http://127.0.0.1",
        );
        assert_eq!(body, "ok\n");
        assert_eq!(
            header_values(&headers, "ployz-server"),
            [machine.id.as_str()]
        );
        let [request_id] = header_values(&headers, "ployz-request-id")[..] else {
            panic!("one ployz-request-id header: {headers}");
        };
        assert_ne!(request_id, "spoofed");
        assert!(!request_id.is_empty());

        let mut replicas = machines
            .iter()
            .map(|machine| format!("{}:1", machine.id))
            .collect::<Vec<_>>();
        replicas.sort();
        assert_trace_page(
            &cluster,
            index,
            machine,
            "example.test",
            "",
            &replicas.join(","),
            "ok",
        );
        assert_trace_page(
            &cluster,
            index,
            machine,
            "missing.test",
            "",
            "",
            "NOT_DEPLOYED",
        );
        assert_eq!(
            cluster
                .machine_shell(
                    index,
                    &format!("curl -fsS http://127.0.0.1{INGRESS_VERIFY_PATH}")
                )
                .unwrap()
                .trim(),
            machine.id.as_str()
        );
        assert_eq!(
            cluster
                .machine_shell(
                    index,
                    &format!(
                        "curl -fsS -H 'Host: example.test' http://127.0.0.1{HOSTNAME_VERIFY_PATH}"
                    ),
                )
                .unwrap()
                .trim(),
            machine.id.as_str()
        );
        cluster
            .machine_shell(index, "test ! -e /var/lib/ployz/ingress/caddy/caddy.json")
            .unwrap();
        let missing = cluster
            .machine_shell(
                index,
                "curl -sS -D - -H 'Host: missing.test' -H 'Accept: application/json' http://127.0.0.1",
            )
            .unwrap()
            .to_ascii_lowercase();
        assert!(missing.starts_with("http/1.1 404"), "{missing}");
        assert!(missing.contains("ployz-error: not_deployed"), "{missing}");
        assert!(missing.contains(r#""code":"not_deployed""#), "{missing}");
    }

    let logs = run_cli(&direct, &["logs", "ployz-system/ingress", "--tail", "1"]);
    let logs = [logs.stdout, logs.stderr].concat();
    assert!(String::from_utf8(logs).unwrap().contains(" ingress/"));

    assert_health_transition(
        &cluster,
        &mut client,
        &machines,
        &api_containers,
        &observations,
    )
    .await;

    assert_start_first_gap(&cluster, &mut client, &machines).await;
    assert_membership_blind(&cluster, &machines, &observations).await;
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn certificate_material_in_cluster_state_is_served_without_restart() {
    let plan = ClusterPlan::new(&format!("l3-certs-{}", process::id()), 2).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    cluster.wait_ready(Duration::from_secs(30)).await.unwrap();
    let first = cluster.initialize_first().await.unwrap();
    poll_until(
        Duration::from_secs(60),
        "the first Machine lists itself",
        async || {
            cluster
                .machines(0)
                .await
                .is_ok_and(|machines| machines.len() == 1)
        },
    )
    .await
    .unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = ployz::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(&direct),
        None,
    )
    .await
    .unwrap();

    cli(&direct, &ingress_role(&first));
    wait_service(&mut client, "ingress", 1).await;

    let api: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
        "service_id": ServiceId::random(),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sh", "-c", "nc -lk -p 8080 -e sh -c 'while read -r l && [ ${#l} -gt 1 ]; do :; done; printf \"HTTP/1.1 200 OK\\r\\nContent-Length: 3\\r\\n\\r\\nok\\n\"'"],
            "pull_policy": "missing"
        },
        "ports": [{
            "mode": "ingress",
            "hostname": "secure.example.test",
            "load_balancer_port": 443,
            "container_port": 8080,
            "http_protocol": "https"
        }]
    }))
    .unwrap();
    let service_id = api.service_id;
    create_and_start(&mut client, &first, api).await;
    wait_running(&mut client, &service_id, 1).await;
    let before = wait_config(&cluster, 0, |config| config.contains("auto_https off")).await;
    assert!(!pins_tls(&before, "secure.example.test"), "{before}");

    let (first_cert, first_key) = self_signed_material("secure.example.test", "first");
    publish_certificate_row(&cluster, 0, "secure.example.test", &first_cert, &first_key);
    wait_config(&cluster, 0, |config| {
        pins_tls(config, "secure.example.test")
    })
    .await;
    assert_eq!(curl_https(&cluster, 0, &first_cert).trim(), "ok");

    let (second_cert, second_key) = self_signed_material("secure.example.test", "second");
    publish_certificate_row(
        &cluster,
        0,
        "secure.example.test",
        &second_cert,
        &second_key,
    );
    poll_until(
        Duration::from_secs(60),
        "Machine 0 serves the second certificate",
        async || {
            let response = curl_https(&cluster, 0, &second_cert);
            if response.trim() == "ok" {
                Ok(())
            } else {
                Err(response)
            }
        },
    )
    .await
    .unwrap();
    assert!(curl_https(&cluster, 0, &first_cert).trim() != "ok");

    let second = cluster.add_machine(0, 1, "machine-2").await.unwrap();
    cli(&direct, &ingress_role(&second));
    wait_config(&cluster, 1, |config| {
        pins_tls(config, "secure.example.test")
    })
    .await;
    poll_until(
        Duration::from_secs(60),
        "Machine 1 serves the second certificate",
        async || {
            let response = curl_https(&cluster, 1, &second_cert);
            if response.trim() == "ok" {
                Ok(())
            } else {
                Err(response)
            }
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn turning_ingress_off_keeps_the_proxy_serving() {
    let plan = ClusterPlan::new(&format!("l3-ingress-off-{}", process::id()), 2).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    let [web1, web2] = cluster.initialize_two().await.unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = ployz::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(&direct),
        None,
    )
    .await
    .unwrap();
    cli(&direct, &ingress_role(&web1));
    wait_service(&mut client, "ingress", 2).await;

    let api: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
        "service_id": ServiceId::random(),
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sh", "-c", "nc -lk -p 8080 -e sh -c 'while read -r l && [ ${#l} -gt 1 ]; do :; done; printf \"HTTP/1.1 200 OK\\r\\nContent-Length: 3\\r\\n\\r\\nok\\n\"'"],
            "pull_policy": "missing"
        },
        "ports": [{
            "mode": "ingress",
            "hostname": "example.test",
            "load_balancer_port": 80,
            "container_port": 8080,
            "http_protocol": "http"
        }]
    }))
    .unwrap();
    let service_id = api.service_id;
    create_and_start(&mut client, &web1, api).await;
    let address = wait_running(&mut client, &service_id, 1)
        .await
        .into_iter()
        .next()
        .unwrap()
        .address
        .unwrap();
    wait_config(&cluster, 1, |config| {
        config.contains(&format!("{}:8080", address.0))
    })
    .await;

    cli(
        &direct,
        &["server", "set", web2.id.as_str(), "--accepts-ingress=false"],
    );
    let web2_ip = cluster.endpoint(1).unwrap().0.ip();
    assert_eq!(
        cluster
            .machine_shell(
                0,
                &format!("curl -fsS -H 'Host: example.test' http://{web2_ip}")
            )
            .unwrap()
            .trim(),
        "ok"
    );
}

/// Run a `curl -D -` script on Machine `index` and split its output into headers and body.
fn response(cluster: &Cluster, index: usize, script: &str) -> (String, String) {
    let output = cluster.machine_shell(index, script).unwrap();
    let (headers, body) = output
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("no header block: {output}"));
    (headers.to_owned(), body.to_owned())
}

fn header_values<'a>(headers: &'a str, name: &str) -> Vec<&'a str> {
    headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
        .collect()
}

/// The trace page Machine `index` answers for `host` over plain HTTP from loopback.
fn assert_trace_page(
    cluster: &Cluster,
    index: usize,
    machine: &Machine,
    host: &str,
    deploy: &str,
    replicas: &str,
    status: &str,
) {
    let (headers, body) = response(
        cluster,
        index,
        &format!("curl -fsS -D - -H 'Host: {host}' http://127.0.0.1/.well-known/ployz/trace"),
    );
    let [request_id] = header_values(&headers, "ployz-request-id")[..] else {
        panic!("one ployz-request-id header: {headers}");
    };
    let lines = body
        .strip_suffix('\n')
        .unwrap_or_else(|| panic!("trace page ends with a newline: {body:?}"))
        .split('\n')
        .map(|line| {
            line.split_once('=')
                .unwrap_or_else(|| panic!("{line:?} in {body}"))
        })
        .collect::<Vec<_>>();
    let keys = lines.iter().map(|(key, _)| *key).collect::<Vec<_>>();
    assert_eq!(
        keys,
        [
            "server",
            "deploy",
            "replicas",
            "status",
            "ip",
            "http",
            "tls",
            "sni",
            "request_id",
            "ts"
        ],
        "{body}"
    );
    let value = |key: &str| lines.iter().find(|(line, _)| *line == key).unwrap().1;
    assert_eq!(value("server"), machine.id.as_str(), "{body}");
    assert_eq!(value("deploy"), deploy, "{body}");
    assert_eq!(value("replicas"), replicas, "{body}");
    assert_eq!(value("status"), status, "{body}");
    assert!(!value("ip").is_empty(), "{body}");
    assert_eq!(value("http"), "HTTP/1.1", "{body}");
    assert_eq!(value("tls"), "", "{body}");
    assert_eq!(value("sni"), "", "{body}");
    assert_eq!(value("request_id"), request_id, "{body}");
    assert!(value("ts").parse::<u64>().is_ok(), "{body}");
}

async fn assert_health_transition(
    cluster: &Cluster,
    client: &mut ployz::connect::Client,
    machines: &[Machine; 3],
    containers: &[ployz_core::ContainerId],
    observations: &[ployz_core::ContainerObservation],
) {
    let removed_address = observations
        .iter()
        .find(|container| container.machine_id == machines[1].id)
        .unwrap()
        .address
        .unwrap();
    for action in [ContainerAction::Stop, ContainerAction::Start] {
        change_container(
            client,
            machines[1].id,
            *containers.get(1).expect("three API containers"),
            action,
            (action == ContainerAction::Stop).then_some(0),
        )
        .await;
        wait_config(cluster, 0, |config| {
            config.contains(&format!("{}:8080", removed_address.0))
                == (action == ContainerAction::Start)
        })
        .await;
    }
}

async fn assert_membership_blind(
    cluster: &Cluster,
    machines: &[Machine; 3],
    observations: &[ployz_core::ContainerObservation],
) {
    let retained_address = observations
        .iter()
        .find(|container| container.machine_id == machines[2].id)
        .unwrap()
        .address
        .unwrap();
    cluster.stop(2).unwrap();
    wait_down(cluster, &machines[2]).await;
    let retained = cluster.ingress_proxy_config(0).unwrap();
    assert!(retained.contains(&format!("{}:8080", retained_address.0)));
}

/// Give `server` the ingress role; the Ingress Proxy follows it with the images its daemon pins.
fn ingress_role(server: &Machine) -> [&str; 4] {
    [
        "server",
        "set",
        server.id.as_str(),
        "--accepts-ingress=true",
    ]
}

fn cli(direct: &str, args: &[&str]) -> String {
    String::from_utf8(run_cli(direct, args).stdout).unwrap()
}

fn run_cli(direct: &str, args: &[&str]) -> process::Output {
    let output = Command::new(env!("CARGO_BIN_EXE_ployz"))
        .arg("--why=test")
        .args([
            "--connect",
            direct,
            "--ployz-config",
            "/missing-ployz-test-config",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ployz {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

async fn wait_service(client: &mut ployz::connect::Client, name: &str, count: usize) -> ServiceId {
    poll_until(
        Duration::from_secs(60),
        &format!("Service {name} lists {count} Containers"),
        async || {
            let live = client
                .live_services(ployz_core::EnvironmentValues::Redacted)
                .await
                .unwrap();
            live.services()
                .into_iter()
                .find(|service| {
                    service.containers.first().is_some_and(|container| {
                        container.as_observation().resolved_spec.name.as_str() == name
                    }) && service.containers.len() == count
                })
                .map(|service| service.service_id)
        },
    )
    .await
    .unwrap()
}

async fn assert_start_first_gap(
    cluster: &Cluster,
    client: &mut ployz::connect::Client,
    machines: &[Machine; 3],
) {
    let requested = |machine: &Machine, response: &str| {
        serde_json::from_value::<RequestedServiceSpec>(serde_json::json!({
            "name": "switch",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": {
                "image": "alpine:3.23.3",
                "command": ["sh", "-c", format!("nc -lk -p 8081 -e sh -c 'while read -r l && [ ${{#l}} -gt 1 ]; do :; done; printf \"HTTP/1.1 200 OK\\r\\nContent-Length: {}\\r\\n\\r\\n{}\\n\"'", response.len() + 1, response)],
                "pull_policy": "missing"
            },
            "placement": { "machines": [machine.id] },
            "ports": [{
                "mode": "ingress",
                "hostname": "switch.test",
                "load_balancer_port": 80,
                "container_port": 8081,
                "http_protocol": "http"
            }],
            "update": { "order": "start_first" }
        }))
        .unwrap()
    };
    let first = requested(&machines[0], "old");
    let service_id = deploy(client, &first).await;
    let old_address = wait_running(client, &service_id, 1)
        .await
        .into_iter()
        .next()
        .unwrap()
        .address
        .unwrap();
    wait_config(cluster, 2, |config| {
        config.contains(&format!("{}:8081", old_address.0))
    })
    .await;

    let replacement = requested(&machines[1], "new");
    let (done, mut deployed) = tokio::sync::watch::channel(false);
    let probe = async {
        while !*deployed.borrow() {
            let response = cluster
                .machine_shell(2, "curl -fsS -H 'Host: switch.test' http://127.0.0.1")
                .expect(
                    "reachable consumer must retain a live upstream during start-first replace",
                );
            assert!(matches!(response.trim(), "old" | "new"), "{response:?}");
            tokio::select! {
                result = deployed.changed() => if result.is_err() { break },
                // real-wait: sampling the real proxy throughout the deploy is the assertion; the deploy emits no per-request event
                () = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
        }
    };
    let replace = async {
        let deployed_service_id = deploy(client, &replacement).await;
        done.send(true).unwrap();
        deployed_service_id
    };
    let ((), deployed_service_id) = tokio::join!(probe, replace);
    assert_eq!(deployed_service_id, service_id);
    let new_address = wait_running(client, &service_id, 1)
        .await
        .into_iter()
        .next()
        .unwrap()
        .address
        .unwrap();
    wait_config(cluster, 2, |config| {
        config.contains(&format!("{}:8081", new_address.0))
            && !config.contains(&format!("{}:8081", old_address.0))
    })
    .await;
    assert_eq!(
        cluster
            .machine_shell(2, "curl -fsS -H 'Host: switch.test' http://127.0.0.1")
            .unwrap()
            .trim(),
        "new"
    );

    cluster
        .machine_shell(2, "kill -STOP $(cat /run/ployzd.pid)")
        .unwrap();
    let replacement = requested(&machines[0], "final");
    assert_eq!(deploy(client, &replacement).await, service_id);
    // The frozen Server is skipped once its listing outlasts the read's deadline. Its
    // proxy never confirmed the switch, so the copy it routes to is left running beside
    // the new one.
    let final_address = wait_running(client, &service_id, 2)
        .await
        .into_iter()
        .filter_map(|copy| copy.address)
        .find(|address| *address != new_address)
        .unwrap();
    let delayed = cluster
        .machine_shell(2, "cat /var/lib/ployz/ingress/caddy/Caddyfile")
        .unwrap();
    assert!(delayed.contains(&format!("{}:8081", new_address.0)));
    assert!(!delayed.contains(&format!("{}:8081", final_address.0)));
    assert_eq!(
        cluster
            .machine_shell(2, "curl -fsS -H 'Host: switch.test' http://127.0.0.1",)
            .unwrap()
            .trim(),
        "new"
    );

    cluster
        .machine_shell(2, "kill -CONT $(cat /run/ployzd.pid)")
        .unwrap();
    // Back, the Server catches up on the route it missed, and the next deploy retires the
    // copy the skip left running.
    wait_config(cluster, 2, |config| {
        config.contains(&format!("{}:8081", final_address.0))
    })
    .await;
    apply(client, &replacement).await;
    wait_running(client, &service_id, 1).await;
    wait_config(cluster, 2, |config| {
        config.contains(&format!("{}:8081", final_address.0))
            && !config.contains(&format!("{}:8081", new_address.0))
    })
    .await;
    assert_eq!(
        cluster
            .machine_shell(2, "curl -fsS -H 'Host: switch.test' http://127.0.0.1",)
            .unwrap()
            .trim(),
        "final"
    );
}

async fn deploy(
    client: &mut ployz::connect::Client,
    requested: &RequestedServiceSpec,
) -> ServiceId {
    apply(client, requested)
        .await
        .expect("deployed operations carry a Service ID")
}

/// Deploy `requested`, returning the Service ID its run or replace operations carry,
/// none when the plan only retires copies.
async fn apply(
    client: &mut ployz::connect::Client,
    requested: &RequestedServiceSpec,
) -> Option<ServiceId> {
    let machines = client
        .call::<op::ListMachines>(ListMachinesRequest::default(), Call::read())
        .await
        .unwrap()
        .machines;
    let live = client
        .live_services(ployz_core::EnvironmentValues::Included)
        .await
        .unwrap();
    let snapshot = ployz::deploy::DeploySnapshot {
        machines,
        containers: live
            .containers
            .successes
            .into_iter()
            .flat_map(|success| success.value)
            .collect(),
        ..Default::default()
    };
    let plan = plan_deploy(
        &ployz::deploy::DeployIntent::apply_all(
            Namespace::parse("start-first").unwrap(),
            [requested],
            ployz::deploy::PlanOptions {
                skip_health_monitor: true,
                ..Default::default()
            },
        ),
        &snapshot,
    )
    .unwrap();
    let outcome = client.confirm(&plan, &CancellationToken::new(), None).await;
    assert!(
        matches!(outcome, ployz::deploy::DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    plan.operations.iter().find_map(|row| match &row.operation {
        ployz::deploy::DeployOperation::RunContainer { spec, .. }
        | ployz::deploy::DeployOperation::RunHook { spec, .. } => Some(spec.service_id),
        ployz::deploy::DeployOperation::ReplaceContainer(replacement) => {
            Some(replacement.spec.service_id)
        }
        ployz::deploy::DeployOperation::UpdateContainer(update) => Some(update.spec.service_id),
        ployz::deploy::DeployOperation::PrepareVolumes { .. }
        | ployz::deploy::DeployOperation::WaitHealthy { .. }
        | ployz::deploy::DeployOperation::StopContainer { .. }
        | ployz::deploy::DeployOperation::RemoveContainer { .. }
        | ployz::deploy::DeployOperation::StopHook { .. }
        | ployz::deploy::DeployOperation::RemoveVolume { .. } => None,
    })
}

async fn wait_down(cluster: &Cluster, machine: &Machine) {
    poll_until(
        Duration::from_secs(90),
        "Machine observed Down",
        async || {
            cluster.machines(0).await.is_ok_and(|observations| {
                observations.iter().any(|observation| {
                    observation.machine.id == machine.id
                        && observation.membership == MembershipObservation::Down
                })
            })
        },
    )
    .await
    .unwrap();
}

async fn create_and_start(
    client: &mut ployz::connect::Client,
    machine: &Machine,
    spec: ResolvedServiceSpec,
) -> ployz_core::ContainerId {
    containers::run_routed(
        client,
        machine.id,
        ContainerKind::ServiceContainer,
        Namespace::parse("app").unwrap(),
        spec,
    )
    .await
    .unwrap()
}

async fn start_container(
    client: &mut ployz::connect::Client,
    machine_id: MachineId,
    container_id: ContainerId,
) {
    containers::start_routed(client, machine_id, container_id)
        .await
        .unwrap();
}

async fn change_container(
    client: &mut ployz::connect::Client,
    machine_id: MachineId,
    container_id: ContainerId,
    action: ContainerAction,
    grace_period_seconds: Option<u16>,
) {
    match action {
        ContainerAction::Start => start_container(client, machine_id, container_id).await,
        ContainerAction::Stop => {
            containers::stop_routed(
                client,
                machine_id,
                container_id,
                StopOptions {
                    signal: None,
                    grace_period_seconds,
                },
            )
            .await
            .unwrap();
        }
        ContainerAction::Restart | ContainerAction::Remove => {
            unreachable!("health transition only starts and stops")
        }
    }
}

async fn wait_running(
    client: &mut ployz::connect::Client,
    service_id: &ServiceId,
    count: usize,
) -> Vec<ployz_core::ContainerObservation> {
    poll_until(
        Duration::from_secs(60),
        "Service becomes ready",
        async || {
            let live = client
                .live_services(ployz_core::EnvironmentValues::Redacted)
                .await
                .unwrap();
            let service = live
                .services()
                .into_iter()
                .find(|service| service.service_id == *service_id)?;
            let running = service
                .containers
                .iter()
                .map(|container| container.as_observation().clone())
                .filter(|container| {
                    matches!(
                        container.runtime,
                        ployz_core::ContainerRuntimeObservation::Running {
                            health: ployz_core::HealthObservation::Healthy
                                | ployz_core::HealthObservation::NotConfigured
                        }
                    )
                })
                .collect::<Vec<_>>();
            (running.len() == count).then_some(running)
        },
    )
    .await
    .unwrap()
}

async fn wait_config(cluster: &Cluster, index: usize, expected: impl Fn(&str) -> bool) -> String {
    poll_until(
        Duration::from_secs(60),
        "Ingress Proxy configuration converges",
        async || match cluster.ingress_proxy_config(index) {
            Ok(config) if expected(&config) => Ok(config),
            Ok(config) => Err(config),
            Err(error) => Err(format!(
                "Ingress Proxy configuration was unavailable: {error}"
            )),
        },
    )
    .await
    .unwrap()
}

fn self_signed_material(hostname: &str, label: &str) -> (String, String) {
    let root = std::env::temp_dir().join(format!(
        "ployz-l3-cert-{hostname}-{label}-{}",
        process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let cert = root.join("cert.pem");
    let key = root.join("key.pem");
    let status = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-keyout",
            key.to_str().unwrap(),
            "-out",
            cert.to_str().unwrap(),
            "-days",
            "1",
            "-nodes",
            "-subj",
            &format!("/CN={label}.{hostname}"),
            "-addext",
            &format!("subjectAltName=DNS:{hostname}"),
        ])
        .status()
        .unwrap();
    assert!(status.success(), "openssl failed for {label}");
    (
        std::fs::read_to_string(cert).unwrap(),
        std::fs::read_to_string(key).unwrap(),
    )
}

fn publish_certificate_row(
    cluster: &Cluster,
    index: usize,
    hostname: &str,
    certificate: &str,
    private_key: &str,
) {
    let body = serde_json::json!({
        "certificate": certificate,
        "private_key": private_key,
    });
    let payload = serde_json::to_string(&serde_json::json!([{
        "query": "INSERT INTO certificates (hostname, body) VALUES (?, ?) ON CONFLICT (hostname) DO UPDATE SET body = excluded.body",
        "params": [hostname, body.to_string()],
    }]))
    .unwrap();
    let quoted = format!("'{}'", payload.replace('\'', "'\"'\"'"));
    cluster
        .machine_shell(
            index,
            &format!(
                r#"token=$(cat /var/lib/ployz/corrosion/.api-token); curl --fail --silent --show-error --http2-prior-knowledge -H "Authorization: Bearer $token" -H 'Content-Type: application/json' --data-binary {quoted} http://127.0.0.1:{CORROSION_API_PORT}/v1/transactions"#
            ),
        )
        .unwrap();
}

fn curl_https(cluster: &Cluster, index: usize, certificate: &str) -> String {
    let quoted_cert = format!("'{}'", certificate.replace('\'', "'\"'\"'"));
    cluster
        .machine_shell(
            index,
            &format!(
                r#"printf %s {quoted_cert} > /tmp/expected.crt; curl -fsS --cacert /tmp/expected.crt --resolve secure.example.test:443:127.0.0.1 https://secure.example.test || true"#
            ),
        )
        .unwrap_or_default()
}

fn pins_tls(config: &str, hostname: &str) -> bool {
    let header = format!("https://{hostname} {{");
    config
        .lines()
        .skip_while(|line| *line != header)
        .take_while(|line| *line != "}")
        .any(|line| line.starts_with("\ttls /config/caddy/certs/"))
}
