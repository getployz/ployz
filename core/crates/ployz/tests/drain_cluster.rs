use ployz::connect::Call;
use std::{
    collections::{BTreeMap, BTreeSet},
    process::{self, Command},
    sync::Arc,
    time::Duration,
};

#[path = "support/big_stack.rs"]
mod big_stack;
#[path = "support/containers.rs"]
mod containers;

use ployz::deploy::plan_deploy;
use ployz::drain::{DrainOutcome, Remaining, ServiceDrain};
use ployz_core::{
    ContainerId, ContainerKind, InspectContainerRequest, ListMachinesRequest, MachineId,
    MachineTarget, Namespace, RequestedServiceSpec, ResolvedServiceSpec, ServiceId, op,
};
use ployz_testkit::{Cluster, ClusterPlan, poll_until};
use tokio_util::sync::CancellationToken;

/// The Project a signed-in [`Cli`] keeps, and the Namespace its Environment deploys to.
const PROJECT: &str = "drain";
const OWNED: &str = "drain-production";

// Reads the request before answering: a reply sent before the request arrives makes Caddy
// drop the connection and count a failure against the upstream.
const SERVE: &str = "nc -lk -p 8080 -e sh -c 'while read -r l && [ ${#l} -gt 1 ]; do :; done; printf \"HTTP/1.1 200 OK\\r\\nX-Container: $(hostname)\\r\\nContent-Length: 3\\r\\n\\r\\nok\\n\"'";

/// Draining web-2 moves a hooked replicated Service and a single-Container Service onto
/// web-1 without a serving gap, without rerunning the hook, on the same images; a rerun,
/// now against an already-cordoned Server, is a no-op.
#[test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
fn drain_moves_containers_off_without_a_gap_or_a_deploy() {
    big_stack::run(moves_containers_off_without_a_gap_or_a_deploy);
}

async fn moves_containers_off_without_a_gap_or_a_deploy() {
    let plan = ClusterPlan::new(&format!("l3-drain-{}", process::id()), 2).unwrap();
    let cluster_name = plan.name().to_owned();
    let cluster = Cluster::create(plan).unwrap();
    let [web1, web2] = cluster.initialize_two().await.unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    let cli = Cli::signed_in(&direct);
    cli.run(&["server", "set", web1.id.as_str(), "--accepts-ingress=true"]);

    let web = serde_json::from_value::<RequestedServiceSpec>(serde_json::json!({
        "name": "web",
        "mode": { "mode": "replicated", "replicas": 2 },
        "container": { "image": "alpine:3.23.3", "command": ["sh", "-c", SERVE], "pull_policy": "missing" },
        "ports": [{ "mode": "ingress", "hostname": "web.test", "load_balancer_port": 80, "container_port": 8080, "http_protocol": "http" }],
        "pre_deploy": { "command": ["true"] },
        "update": { "order": "start_first" }
    }))
    .unwrap();
    // web-2's copies come over its own socket, as over SSH, and run the image the testkit
    // loaded. Through web-1 they would be unsigned, and web-2 would pull alpine itself:
    // that pull shares the loaded image's layers without their compressed content, which
    // no drain can copy.
    let mut on_web2 = connect(&cluster.api_address(1).unwrap()).await;
    let web_id = deploy(&mut on_web2, OWNED, &web).await;
    let solo: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
        "service_id": ServiceId::random(),
        "name": "solo",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "alpine:3.23.3", "command": ["sh", "-c", SERVE], "pull_policy": "missing" },
        "ports": [{ "mode": "ingress", "hostname": "solo.test", "load_balancer_port": 80, "container_port": 8080, "http_protocol": "http" }]
    }))
    .unwrap();
    let solo_id = solo.service_id;
    containers::run_routed(
        &on_web2,
        web2.id,
        ContainerKind::ServiceContainer,
        Namespace::parse(OWNED).unwrap(),
        solo,
    )
    .await
    .unwrap();

    let before = running(&mut client, &[web_id, solo_id], 3).await;
    assert_eq!(
        on(&before, &web2.id),
        2,
        "one web replica and solo start on web-2"
    );
    wait_routed(&cluster, 0, &before).await;
    let hooks = hook_containers(&mut client, &web_id).await;
    assert!(!hooks.is_empty(), "the deploy ran its pre-deploy hook");
    let images = image_ids(&mut client, &before).await;

    cluster.start_probe(0, &["web.test", "solo.test"]).unwrap();
    let drained = tokio::task::spawn_blocking({
        let (cli, server) = (cli.clone(), web2.name.to_string());
        move || cli.run(&["server", "drain", &server])
    })
    .await
    .unwrap();
    let probes = cluster.stop_probe(0).unwrap();
    assert!(!probes.is_empty());
    if let Some(failed) = probes
        .iter()
        .find(|line| line.split(' ').nth(3) != Some("200"))
    {
        let timeline = cluster.timeline(&probes).unwrap();
        let path = std::env::temp_dir().join(format!("{cluster_name}-timeline.log"));
        std::fs::write(&path, timeline.join("\n")).unwrap();
        let at = timeline.iter().position(|line| line == failed).unwrap_or(0);
        let window = timeline
            .iter()
            .skip(at.saturating_sub(150))
            .take(200)
            .map(String::as_str)
            .collect::<Vec<_>>();
        panic!(
            "{failed} failed during the drain; full timeline in {}:\n{}",
            path.display(),
            window.join("\n")
        );
    }
    assert!(
        drained.contains(&format!(
            "{OWNED}/web  moved to {}, old copy stopped  done",
            web1.name
        )) && drained.contains(&format!(
            "{OWNED}/solo  moved to {}, old copy stopped  done",
            web1.name
        )) && drained.contains(&format!(
            "Still on {}: ployz-system/ingress, ployz-system/ingress-holder\n",
            web2.name
        )),
        "{drained}"
    );

    let after = running(&mut client, &[web_id, solo_id], 3).await;
    assert_eq!(on(&after, &web1.id), 3, "everything runs on web-1");
    assert_eq!(hook_containers(&mut client, &web_id).await, hooks);
    let mut moved_images = image_ids(&mut client, &after)
        .await
        .into_values()
        .collect::<Vec<_>>();
    let mut original_images = images.into_values().collect::<Vec<_>>();
    moved_images.sort();
    original_images.sort();
    assert_eq!(moved_images, original_images);

    let rerun: serde_json::Value =
        serde_json::from_str(&cli.run(&["--json", "server", "drain", web2.name.as_str()])).unwrap();
    assert_eq!(
        rerun.pointer("/server/name"),
        Some(&serde_json::json!(web2.name.as_str())),
        "--json carries the report as the SDK returns it"
    );
    assert_eq!(rerun.get("services"), Some(&serde_json::json!([])));
    assert_eq!(rerun.get("complete"), Some(&serde_json::json!(true)));
    assert_eq!(
        rerun.get("note"),
        Some(&serde_json::json!(
            "Turning the services role back on does not move anything back."
        ))
    );
    // The Ingress Proxy follows the ingress role, not the services role.
    assert_eq!(
        rerun.get("remaining"),
        Some(&serde_json::json!({
            "kind": "observed",
            "services": ["ployz-system/ingress", "ployz-system/ingress-holder"],
            "unchosen": [],
        }))
    );
    assert_eq!(
        running(&mut client, &[web_id, solo_id], 3)
            .await
            .into_keys()
            .collect::<BTreeSet<_>>(),
        after.into_keys().collect::<BTreeSet<_>>()
    );
}

/// `latest` moves on in the registry before the drain; the moved Container still runs
/// the image it ran, not the newer `latest`.
#[test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
fn drain_keeps_the_running_image_when_its_tag_moved() {
    big_stack::run(keeps_the_running_image_when_its_tag_moved);
}

async fn keeps_the_running_image_when_its_tag_moved() {
    let plan = ClusterPlan::new(&format!("l3-drain-tag-{}", process::id()), 2).unwrap();
    let registry = format!("{}-registry", plan.name());
    let network = plan.network();
    let labels = plan
        .labels()
        .into_iter()
        .flat_map(|(key, value)| ["--label".to_owned(), format!("{key}={value}")])
        .collect::<Vec<_>>();
    let cluster = Cluster::create(plan).unwrap();
    let [web1, web2] = cluster.initialize_two().await.unwrap();
    let mut run = vec!["run", "-d", "--name", &registry, "--network", &network];
    run.extend(labels.iter().map(String::as_str));
    run.push("registry:2");
    docker(&run);
    // Docker trusts plain HTTP only on loopback, so each Machine forwards loopback to it.
    for index in 0..2 {
        cluster
            .machine_shell(
                index,
                &format!(
                    "nohup socat TCP-LISTEN:5000,fork,reuseaddr TCP:{registry}:5000 >/dev/null 2>&1 &"
                ),
            )
            .unwrap();
    }
    let image = "127.0.0.1:5000/drain-app:latest";
    cluster
        .machine_shell(
            1,
            &format!(
                "for i in $(seq 50); do docker tag alpine:3.23.3 {image} && docker push {image} && exit 0; sleep 0.2; done; exit 1"
            ),
        )
        .unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    let cli = Cli::signed_in(&direct);
    // A Server pulls an image from a private address only for a signed or full-access
    // create, so this deploy plans and runs on web-2's own socket, as over SSH.
    let mut on_web2 = connect(&cluster.api_address(1).unwrap()).await;
    // web-1 takes no Services yet, so the only replica pulls `latest` on web-2.
    cli.run(&[
        "server",
        "set",
        web1.id.as_str(),
        "--accepts-services=false",
    ]);
    wait_accepts_services(&mut on_web2, &web1.id, false).await;
    let app = serde_json::from_value::<RequestedServiceSpec>(serde_json::json!({
        "name": "app",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": image, "command": ["sleep", "infinity"], "pull_policy": "always" }
    }))
    .unwrap();
    let app_id = deploy(&mut on_web2, OWNED, &app).await;
    cli.run(&["server", "set", web1.id.as_str(), "--accepts-services=true"]);
    wait_accepts_services(&mut client, &web1.id, true).await;
    let before = running(&mut client, &[app_id], 1).await;
    assert_eq!(on(&before, &web2.id), 1);
    let original = image_ids(&mut client, &before)
        .await
        .into_values()
        .next()
        .unwrap();

    // Retag `latest` to a different image, and leave web-1 holding that one.
    cluster
        .machine_shell(
            0,
            &format!(
                "docker create --name retag alpine:3.23.3 true && docker commit --change 'LABEL drain=v2' retag {image} && docker rm retag && docker push {image}"
            ),
        )
        .unwrap();
    let retagged = cluster
        .machine_shell(
            0,
            &format!("docker image inspect --format '{{{{.Id}}}}' {image}"),
        )
        .unwrap();
    assert_ne!(retagged.trim(), original);

    let drained = cli.run(&["server", "drain", web2.name.as_str()]);
    assert!(
        drained.contains(&format!(
            "{OWNED}/app  moved to {}, old copy stopped  done",
            web1.name
        )),
        "{drained}"
    );
    let after = running(&mut client, &[app_id], 1).await;
    assert_eq!(on(&after, &web1.id), 1);
    assert_eq!(
        image_ids(&mut client, &after)
            .await
            .into_values()
            .next()
            .unwrap(),
        original
    );
}

/// With web-1 taking no Services, draining web-2 leaves every Service running there,
/// each reported with why, and exits partial.
#[tokio::test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
async fn drain_leaves_what_it_cannot_move() {
    let plan = ClusterPlan::new(&format!("l3-drain-stays-{}", process::id()), 2).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    let [web1, web2] = cluster.initialize_two().await.unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = connect(&direct).await;
    let cli = Cli::signed_out(&direct);
    cli.run(&[
        "server",
        "set",
        web1.id.as_str(),
        "--accepts-services=false",
    ]);
    wait_accepts_services(&mut client, &web1.id, false).await;
    cluster
        .machine_shell(1, "docker volume create drain_data")
        .unwrap();

    let spec = |name: &str, extra: serde_json::Value| {
        let mut spec = serde_json::json!({
            "service_id": ServiceId::random(),
            "name": name,
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "alpine:3.23.3", "command": ["sleep", "infinity"], "pull_policy": "missing" }
        });
        spec.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value::<ResolvedServiceSpec>(spec).unwrap()
    };
    let mount = |source: serde_json::Value| {
        serde_json::json!({
            "volumes": [{ "reference": "data", "source": source }],
            "mounts": [{ "volume": "data", "target": "/data" }]
        })
    };
    let volume = spec(
        "volume",
        mount(serde_json::json!({ "kind": "external", "name": "drain_data" })),
    );
    let bind = spec(
        "bind",
        mount(serde_json::json!({ "kind": "bind", "machine_path": "/tmp" })),
    );
    let free = spec("free", serde_json::json!({}));
    let mixed = spec("mixed", serde_json::json!({}));
    let mut newer = mixed.clone();
    newer.container.command = vec!["sleep".into(), "999999".into()];
    let ids = [
        volume.service_id,
        bind.service_id,
        free.service_id,
        mixed.service_id,
    ];
    // A Server runs a spec that mounts data only when it is signed or comes over its own
    // socket, so these go to web-2's, as over SSH.
    let on_web2 = connect(&cluster.api_address(1).unwrap()).await;
    for spec in [volume, bind, free, mixed, newer] {
        containers::run(
            &on_web2,
            web2.id,
            ContainerKind::ServiceContainer,
            Namespace::parse("app").unwrap(),
            spec,
        )
        .await
        .unwrap();
    }
    let before = running(&mut client, &ids, 5).await;

    // Signed out: nothing here could start on web-1, so the drain goes ahead.
    let (code, report) = cli.status(&["--json", "server", "drain", web2.name.as_str()]);
    assert_eq!(
        code,
        Some(3),
        "a drain that leaves Services behind is partial"
    );
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report.get("complete"), Some(&serde_json::json!(false)));
    let services: Vec<ServiceDrain> =
        serde_json::from_value(report.get("services").cloned().unwrap_or_default()).unwrap();
    let result = |service: &str| {
        services
            .iter()
            .find(|entry| entry.service.to_string() == format!("app/{service}"))
            .unwrap_or_else(|| panic!("{service} is reported: {report}"))
            .outcome
            .clone()
    };
    let stays = |service: &str| {
        let outcome = result(service);
        let DrainOutcome::Stays { reason } = &outcome else {
            panic!("{service} stays: {outcome:?}");
        };
        reason.to_string()
    };
    for (service, reason) in [
        ("volume", format!("its Volume is on {}", web2.name)),
        ("bind", format!("Bind Mount on {}", web2.name)),
        ("mixed", "mid-rollout: deploy it first".to_owned()),
    ] {
        assert_eq!(stays(service), reason);
    }
    assert!(stays("free").starts_with("no eligible Server"));
    let Remaining::Observed {
        services: remaining,
        ..
    } = serde_json::from_value(report.get("remaining").cloned().unwrap_or_default()).unwrap()
    else {
        panic!("what remains is observed: {report}");
    };
    let remaining = remaining
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    for service in ["volume", "bind", "free", "mixed"] {
        assert!(remaining.contains(&format!("app/{service}")), "{report}");
    }

    let after = running(&mut client, &ids, 5).await;
    assert_eq!(on(&after, &web2.id), 5, "nothing moved or was removed");
    assert_eq!(
        after.into_keys().collect::<BTreeSet<_>>(),
        before.into_keys().collect::<BTreeSet<_>>()
    );
}

async fn connect(direct: &str) -> ployz::connect::Client {
    ployz::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(direct),
        None,
    )
    .await
    .unwrap()
}

/// The ployz CLI on a config of its own, so no device key of this computer's signs,
/// connected straight to one Server's own socket, as over SSH.
#[derive(Clone)]
struct Cli {
    direct: String,
    dir: Arc<tempfile::TempDir>,
    signed_in: bool,
}

impl Cli {
    /// With no Config Store, a drain moves nothing that could start on another Server.
    fn signed_out(direct: &str) -> Self {
        Self {
            direct: direct.to_owned(),
            dir: Arc::new(tempfile::tempdir().unwrap()),
            signed_in: false,
        }
    }

    /// With a Config Store of its own, as signing in to Ployz Cloud gives one. Its Project
    /// owns [`OWNED`] from its first deploy, which deploys nothing, so a drain moves that
    /// Namespace's Services, each with what the Store keeps for it. It keeps no version
    /// for the Services these tests start, so web-1 starts each moved copy because this
    /// CLI reaches it over its own socket.
    fn signed_in(direct: &str) -> Self {
        let cli = Self {
            signed_in: true,
            ..Self::signed_out(direct)
        };
        cli.run(&["project", "new", PROJECT]);
        cli.run(&["--json", "deploy"]);
        cli
    }

    fn run(&self, args: &[&str]) -> String {
        let (code, stdout) = self.status(args);
        assert_eq!(code, Some(0), "ployz {} failed: {stdout}", args.join(" "));
        stdout
    }

    /// Exit code and stdout; stderr goes to the test output.
    fn status(&self, args: &[&str]) -> (Option<i32>, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ployz"));
        command
            .arg("--why=test")
            .args(["--connect", &self.direct])
            .env("PLOYZ_CONFIG", self.dir.path().join("config.yaml"))
            .env_remove("PLOYZ_TOKEN")
            .env_remove("PLOYZ_STORE")
            .env_remove("PLOYZ_PROJECT")
            .env_remove("PLOYZ_ENV");
        if self.signed_in {
            command.env(
                "PLOYZ_STORE",
                format!("sqlite:{}", self.dir.path().join("store.db").display()),
            );
        }
        let output = command
            .args(args)
            .stderr(std::process::Stdio::inherit())
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
        )
    }
}

fn docker(args: &[&str]) {
    let output = Command::new("docker").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "docker {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn deploy(
    client: &mut ployz::connect::Client,
    namespace: &str,
    requested: &RequestedServiceSpec,
) -> ServiceId {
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
            Namespace::parse(namespace).unwrap(),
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
    plan.operations
        .iter()
        .find_map(|row| {
            if let ployz::deploy::DeployOperation::RunContainer { spec, .. } = &row.operation {
                Some(spec.service_id)
            } else {
                None
            }
        })
        .expect("the deploy runs a Container")
}

/// Running ServiceContainers of these Services, by Container ID.
async fn running(
    client: &mut ployz::connect::Client,
    services: &[ServiceId],
    count: usize,
) -> BTreeMap<ContainerId, ployz_core::ContainerObservation> {
    poll_until(Duration::from_secs(60), "running Containers", async || {
        let live = client
            .live_services(ployz_core::EnvironmentValues::Redacted)
            .await
            .unwrap();
        let running = live
            .services()
            .into_iter()
            .filter(|service| services.contains(&service.service_id))
            .flat_map(|service| service.containers)
            .map(|container| container.as_observation().clone())
            .filter(|container| {
                matches!(
                    container.runtime,
                    ployz_core::ContainerRuntimeObservation::Running { .. }
                )
            })
            .map(|container| (container.container_id, container))
            .collect::<BTreeMap<_, _>>();
        if running.len() == count {
            Ok(running)
        } else {
            Err(format!(
                "expected {count} running Containers, saw {}",
                running.len()
            ))
        }
    })
    .await
    .unwrap()
}

fn on(
    containers: &BTreeMap<ContainerId, ployz_core::ContainerObservation>,
    machine: &MachineId,
) -> usize {
    containers
        .values()
        .filter(|container| container.machine_id == *machine)
        .count()
}

async fn hook_containers(
    client: &mut ployz::connect::Client,
    service: &ServiceId,
) -> BTreeSet<ContainerId> {
    client
        .live_services(ployz_core::EnvironmentValues::Redacted)
        .await
        .unwrap()
        .services()
        .into_iter()
        .filter(|observed| observed.service_id == *service)
        .flat_map(|observed| observed.hook_containers)
        .map(|container| container.as_observation().container_id)
        .collect()
}

async fn image_ids(
    client: &mut ployz::connect::Client,
    containers: &BTreeMap<ContainerId, ployz_core::ContainerObservation>,
) -> BTreeMap<ContainerId, String> {
    let mut images = BTreeMap::new();
    for (id, container) in containers {
        let details = client
            .call::<op::InspectContainer>(
                InspectContainerRequest { container_id: *id },
                Call::read().to(&MachineTarget::from(&container.machine_id)),
            )
            .await
            .unwrap();
        images.insert(*id, details.image_id.expect("the daemon reports image IDs"));
    }
    images
}

/// web-1's Ingress Proxy routes to every one of these Containers.
async fn wait_routed(
    cluster: &Cluster,
    index: usize,
    containers: &BTreeMap<ContainerId, ployz_core::ContainerObservation>,
) {
    poll_until(
        Duration::from_secs(90),
        "web-1's Ingress Proxy routes to every Container",
        async || match cluster.ingress_proxy_config(index) {
            Ok(config)
                if containers.values().all(|container| {
                    container
                        .address
                        .is_some_and(|address| config.contains(&format!("{}:8080", address.0)))
                }) =>
            {
                Ok(())
            }
            Ok(config) => Err(config),
            Err(error) => Err(format!(
                "Ingress Proxy configuration was unavailable: {error}"
            )),
        },
    )
    .await
    .unwrap();
}

async fn wait_accepts_services(client: &mut ployz::connect::Client, id: &MachineId, accepts: bool) {
    poll_until(
        Duration::from_secs(30),
        "Machine's accepts_services flag",
        async || {
            let machines = client
                .call::<op::ListMachines>(ListMachinesRequest::default(), Call::read())
                .await
                .unwrap()
                .machines;
            machines.iter().any(|machine| {
                machine.machine.id == *id && machine.machine.accepts_services == accepts
            })
        },
    )
    .await
    .unwrap();
}
